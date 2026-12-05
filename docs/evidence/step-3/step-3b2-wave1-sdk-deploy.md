# Step 3b-2, wave 1, engineer H: job SDK, report, probe, deployment

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2 ("What a job sees", "The report application", "Containers and limits", "Processes and networks", "Deployment"). Plan: `docs/evidence/step-3/step-3b2-plan.md` §3.3, §3.8–§3.10, Q4, Q5, Q20, Q23, row H of §5.2, §5.6.

Status: done for every file this part owns. The Dockerfile stages are **unbuilt**: there is no Docker here. They were checked by reading and by the Compose test (every `COPY` source exists, every binary named is produced by a copied crate). They are built for the first time in the host trial, and only after the release refresh (see "Needs the lead" 1).

---

## What other crates see

### `stratum-node-sdk` (unpublished, blocking, no async runtime; links node-core and work-wire only)

```rust
pub use stratum_node_core;              // re-exported: pod paths, IDs, ValidManifest
pub use stratum_work_wire;              // re-exported: LeaseSecret, JobResult, ResultAck

pub mod env {
    pub const LEASE_DEADLINE_ENV, POD_ENV, INSTALLATION_ENV, PERIOD_ENV, PERIOD_START_ENV, PERIOD_END_ENV: &str;
    pub struct PeriodBounds { pub start: UnixTime, pub end: UnixTime }
    pub struct JobEnvironment;          // Debug shows LeaseSecret(<redacted>)
    impl JobEnvironment {
        pub fn from_process() -> Result<Self, EnvError>;
        pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, EnvError>;
        pub fn secret(&self) -> &LeaseSecret;                 // the one type, stratum_work_wire::lease::LeaseSecret
        pub fn with_secret(&self, secret: LeaseSecret) -> Self;  // a copy presenting another secret (the probe)
        pub fn deadline(&self) -> UnixTime; pub fn pod(&self) -> &PodPath; pub fn owner(&self) -> &DidNostr;
        pub fn installation(&self) -> InstallationId; pub fn period(&self) -> u64;
        pub fn period_bounds(&self) -> Option<PeriodBounds>;
    }
    pub enum Problem { Missing, Malformed, BoundsOutOfOrder }   // #[non_exhaustive]
    pub struct EnvError;                // name() -> &'static str, problem(); never carries a value
}

pub mod clock {
    pub trait Clock: Send + Sync + Debug { fn now(&self) -> Duration /* since epoch */; fn sleep(&self, Duration); }
    pub struct SystemClock;
    pub struct ManualClock;             // at(now), advance(by), sleeps() -> Vec<Duration>; clones share time; sleep advances
}

pub mod http {
    pub const MAX_BODY_BYTES: usize;    // 16 MiB
    pub enum Method { Get, Head, Put, Delete, Post }            // #[non_exhaustive]
    pub struct BadRequest;
    pub struct Request;                 // new(method, target) -> Result; if_none_match_any(); if_match(etag) -> Result;
                                        // json(body); body_with_type(ct, body); method(); target(); body()
    pub struct Response;                // new(status, headers, body); status(); header(name); body(); into_body();
                                        // error_code() -> Option<String>; retry_after() -> Option<Duration>
}

pub mod client {
    pub const DEFAULT_LEASE_DIR: &str = "/run/stratum";
    pub const BACKOFF: [Duration; 5] = [2, 4, 8, 16, 30] s;    // the last repeats
    pub const CUT_OFF: Duration = 60 s;
    pub const DEFAULT_EXCHANGE_TIMEOUT: Duration = 120 s;
    pub const RETRIED_503_CODES: [&str; 6];                     // gate_unavailable busy lease_starting lease_expired pod_unavailable pod_auth_refused
    pub fn socket_in(lease_dir: &Path) -> PathBuf;              // <dir>/pod.sock
    pub enum Verdict { Retry { retry_after }, Refused, NotGranted, InsufficientStorage, Answer }
    pub fn classify(method: Method, response: &Response) -> Verdict;
    pub enum JobError { Refused { status, code }, NotGranted, InsufficientStorage,
                        GaveUp { attempts, last }, Unexpected { status, code }, Protocol(String) }
    pub struct LeaseClient;
    impl LeaseClient {
        pub fn new(socket: impl Into<PathBuf>, env: JobEnvironment) -> Self;
        pub fn with_clock(self, impl Clock + 'static) -> Self; pub fn with_timeout(self, Duration) -> Self;
        pub fn environment(&self) -> &JobEnvironment; pub fn socket(&self) -> &Path; pub fn clock(&self) -> &dyn Clock;
        pub fn send_once(&self, &Request) -> io::Result<Response>;     // no retry
        pub fn send(&self, &Request) -> Result<Response, JobError>;    // the retry table
        pub fn report(&self, &JobResult) -> Result<ResultAck, JobError>;  // POST /_lease/v1/result
    }
}
```

On the wire, every request is a new connection: `<METHOD> <target> HTTP/1.1`, `Host: localhost`, `Authorization: Bearer <64 lower-case hex>`, `Connection: close`, then `If-None-Match`/`If-Match`/`Content-Type` if set, and `Content-Length` for a body (`0` for an empty `PUT` or `POST`; absent on `GET`, `HEAD` and `DELETE` without a body). The request head is built in zeroised memory. Responses are read with `Content-Length` framing or to end of stream; a transfer coding is refused.

### `stratum-report`: two binaries, a library, two manifests

| Item | Shape |
|---|---|
| `stratum-report` (`src/main.rs`) | No argument in the image. `--lease-dir <dir>` (default `/run/stratum`), which the fake engine appends. Prints one JSON line on stdout: `{"outcome","resource","sha256","length","job","state"}` or `{"error"}`. Exit 0 for `created`/`existing`/`conflict` reported; 3 for `insufficient_storage`/`not_granted` reported; 2 for a refusal (no result); 1 for any other failure; 64 for a usage error. Progress (`{"paused": <path>}`) on stderr |
| Report behaviour | `GET <pod>reports-input/` (must be 200); while `HEAD <pod>reports-input/stratum-report.pause` is 200, wait 1 s and check again, until 404 or the retry cut-off; `PUT <pod>reports/<installation>-<period>.json` with `If-None-Match: *` and body `{"installation","period","period_start","period_end","listing_sha256","listing_length"}` (bounds `null` for a manual installation); 200/201/204 → `created`; 412 → `GET` it: installation and period match → `existing`, else or unparsable → `conflict`, with the SHA-256 and length of the bytes read; 404 after the 412 → write again once more; then, while `HEAD <pod>reports-input/stratum-report.pause-result` is 200, wait the same way (the hold for E3b.18's "crash after the result write"); then `POST /_lease/v1/result` |
| `stratum-probe` (`src/bin/stratum-probe.rs`) | Global `--lease-dir`. Subcommands: `mountinfo`, `net [--connect <addr>] [--lookup <name>]`, `cgroup [--root]`, `limits-memory [--bytes]`, `limits-pids [--max]`, `limits-cpu [--threads] [--secs]`, `limits-tmp [--bytes] [--dir]`, `head-loop [--interval-ms 250] [--max-secs]`, `flood [--secs] [--retry]`, `refusal <case> [--bytes]`, `refusals`, `write [--name]`, `exit-with <code>`. Each prints one JSON object `{"probe": <name>, …}` (the loops and fills also print progress lines). With **no** subcommand (as the runner runs every job) it reads `reports-input/probe-plan.json`, a JSON array of argument lists, runs each and writes each outcome to `probe/<installation>-<period>-<n>.json` with `If-None-Match: *`; `exit-with` ends the plan with that code |
| Refusal cases | `outside-grant` `GET private/` (403 `outside_grant`); `read-only` `PUT reports-input/probe-write.txt` (405); `method` `DELETE probe/probe-delete.txt` (405); `acl` `GET probe/.acl` (403 `outside_grant`); `other-pod` `GET /pods/<another valid key>/probe/` (the owner's key with its last hex digit changed to the first digit that still parses as a key, so the path parser accepts it; 403 `outside_grant`); `query` `GET reports-input/?x=1` (400); `body-on-get` (400); `oversize` `PUT probe/oversize.bin` with 65 537 bytes (413); `bad-secret` (a fresh random secret; the contract fixes no answer); `not-a-route` `GET /not-a-route` (404). Each is sent once, never retried; the outcome has `status`, `code`, `empty_body`, `expected_status`, `expected_code` |
| `head-loop` lines | `{"probe":"head-loop","method","target","status","code","empty_body","t_ms","unix_ms"}`: `unix_ms` is the wall clock, so a test can compare each answer with the moment of a withdrawal |
| Library | `stratum_report::report::{run, Finished, ReportBody, INPUT_CONTAINER, OUTPUT_CONTAINER, PAUSE_FILE, PAUSE_BEFORE_RESULT_FILE, PAUSE_POLL}`; `stratum_report::probe::{mountinfo, net, cgroup, limits_memory, limits_pids, limits_cpu, limits_tmp, exchange, refusal, Refusal, write, job_error, head_loop, flood, FloodMode, READ_CONTAINER, WRITE_CONTAINER, PLAN_FILE, CGROUP_FILES}` |
| Manifests | `crates/stratum-report/manifests/report.json`: `reports-input/` `Read` `GET,HEAD`; `reports/` `Read,Write` `GET,HEAD,PUT`; workspace `none`; `max_body_bytes` 65 536; limits 0.5 CPU, 128 MiB, 32 processes, 16 MiB scratch, 600 s. `manifests/probe.json`: `reports-input/` `Read` `GET,HEAD`; `probe/` `Read,Write` `GET,HEAD,PUT` (no `DELETE`); limits 1 CPU, 256 MiB, 64, 32 MiB, 600 s. **`image_id` is a zero digest in both** until the image is built: put the loaded image's ID in before approving (deploy README shows the `jq` line; the test checks both forms validate) |

### Deployment files

| File | What changed |
|---|---|
| `deploy/Dockerfile` | Workspace stage copies `stratum-work-wire`, `stratum-pod-proxy`, `stratum-runner`, `stratum-node-sdk`, `stratum-report` and builds `stratum-pod-proxy`, `stratum-runner`, `stratum-report`, `stratum-probe` with cargo-auditable (each checked by `assert-auditable`). New mount point `/vol/proxy-run`. New stages `pod-proxy`, `runner`, `report`, `probe` on the gate's distroless base, each `USER 65532:65532`, ENTRYPOINT its binary, **no `VOLUME`, no `CMD`**. The node stage gains `/run/proxy` |
| `deploy/registry-workspace.sh` | `internal=` gains the five crates; never `stratum-fake-docker`. The path check now names only `stratum-node-core`/`-config` (the old `crates/stratum-node-` pattern would have matched `stratum-node-sdk`) |
| `deploy/compose.yml` | `node`: `--proxy-socket-dir /run/proxy`, `--runner-socket /run/runner/runner.sock`, `proxy-run:/run/proxy` (rw), runner bridge `${STRATUM_RUNNER_BRIDGE}` long bind read-only at `/run/runner`. New `proxy` service (image `stratum-pod-proxy:<version>`, stage `pod-proxy`): hardening anchor, `proxy-gate` only, `signer-app:/run/signer-app:ro`, `proxy-run:/run/proxy:ro`, lease bridge `${STRATUM_LEASE_BRIDGE}` long bind rw at `/run/leases`, flags `--controller-socket /run/proxy/proxy.sock --signer-socket /run/signer-app/signer-app.sock --gate gate-proxy-listener:7462 --lease-dir /run/leases`, `restart: unless-stopped`. New volume `proxy-run`. The gate's two aliases are untouched |
| `deploy/tenant-compose.yml` (new) | Project `stratum-tenant` (override with `COMPOSE_PROJECT_NAME`). One service `runner`, image `stratum-runner:<version>`: `user: "0:0"`, `read_only`, `cap_drop: [ALL]`, `no-new-privileges`, `network_mode: none`, `restart: unless-stopped`, `serve --socket /run/runner/runner.sock --docker-socket /var/run/docker.sock --node ${STRATUM_NODE_DID} --lease-bridge ${STRATUM_LEASE_BRIDGE} --cgroup-root /sys/fs/cgroup-tenant --max-*` (ceilings from `STRATUM_RUNNER_MAX_*`, contract defaults). Three long binds, `create_host_path: false`: `${STRATUM_TENANT_DOCKER_SOCKET}` → `/var/run/docker.sock`, `${STRATUM_RUNNER_BRIDGE}` → `/run/runner` (rw), `${STRATUM_TENANT_CGROUP_SLICE}` → `/sys/fs/cgroup-tenant` (ro) |
| `deploy/README.md` | Title and "What runs" for 3b-2; volumes and the two binds; networks; env files; "Host preparation (3b-2)" by reference to `deploy/host/README.md`; "The tenant project (3b-2)" with job images, loading and the manifest's image ID; "Start order (3b-2)"; "Upgrading a Step 3b-1 deployment" |

Every required variable uses `${NAME:?message}`, so Compose refuses to run any command on the file while it is unset.

---

## Decisions I took

1. **The secret type is work-wire's `LeaseSecret`**, the node's one lease secret type (redacting `Debug`/`Display`, zeroised). The SDK adds no second type.
2. **A connection that fails before an answer is retried like an outage**, under the same backoff and cut-off. The contract's table lists answers only, but E3b.18's proxy-restart crash point needs the job to reconnect on the same path. A failure after the request was sent leaves the outcome unknown, as after 502/504, and the retry is a new, equally conditional request.
3. **A `HEAD` answer has no body, so its `error.code` cannot be read.** Found by a failing test: the proxy's `403 lease_revoked` to a `HEAD` is indistinguishable from the pod server's empty 403. The SDK therefore treats any 503 to a `HEAD` as retryable and any 403 to a `HEAD` as a refusal (never `not_granted`). The report uses `HEAD` only for the pause file, where a refusal is the right reading.
4. **Unlisted answers go back to the caller unretried** (412, 404, 405, 413, 400, a 503 with any other or no code). A 403 with an error body is a refusal whatever its code.
5. **The pause is a file checked with `HEAD` every second**, until it is gone or the retry cut-off (60 s before the deadline) arrives; then the write is attempted. A withdrawal during the pause shows as `lease_revoked` on the next check and ends the job with no write. **A second pause file, `stratum-report.pause-result`**, holds the report between its write and its result report, so wave 2 can kill the job, the proxy or the daemon in that window (E3b.18, "after the result write"). The contract names one pause file; this second one is my addition, part of the image like the first.
6. **Exit codes of the report**: 0 / 3 / 2 / 1 / 64 as tabled above. The controller reads the result, not the exit code, so these only help a reader of the runner's list.
7. **Probe plan mode** (no subcommand reads `reports-input/probe-plan.json` and writes each outcome into `probe/`). The real runner sets no command, and with logging off a job's stdout is lost on the real daemon; a second image per probe would need a separate approval each.
8. **The manifests' `image_id` is a zero digest**, valid by shape, replaced at approval. The image ID exists only once the image is built.
9. **Image names follow the contract**: `stratum-pod-proxy` (stage `pod-proxy`) and `stratum-runner` (stage `runner`), where the plan wrote a stage `proxy`. The Compose test requires image `stratum-<stage>:<version>`.
10. **The runner image keeps `USER 65532:65532`**; only the tenant Compose file runs it as `0:0`, so the image started any other way cannot reach the daemon socket.
11. **Bind sources are compared by variable name** in the Compose test, so the test checks that the runner's `--lease-bridge` is the proxy's lease bind, and the runner's bridge bind is the node's.
12. **The SDK re-exports `stratum_node_core` and `stratum_work_wire`**, because `stratum-report` has no direct node-core dependency and its manifest test needs `ValidManifest`.
13. **Test support is shared by `#[path]`**: the scripted lease socket lives in `stratum-node-sdk/tests/support/mod.rs` and the report's tests include it, so the SDK ships no test server.

---

## Expectations

| ID | Tests | Mutation that fails them (tried and reverted where marked ✓) |
|---|---|---|
| E3b.19 (job retry half) | `stratum-node-sdk/tests/retry.rs`: `e3b_19_every_retryable_answer_is_retried_with_a_new_request`, `…_pod_auth_refused_is_retried_after_its_retry_after`, `…_backoff_is_2_4_8_16_then_30`, `…_retry_after_is_used_only_when_longer`, `…_no_retry_starts_later_than_60_s_before_the_deadline`, `…_a_retry_after_past_the_cut_off_ends_without_waiting`, `…_a_retry_exactly_at_the_cut_off_is_made`, `…_refusals_end_the_job_at_once`, `…_an_empty_403_is_not_granted_and_507_is_insufficient_storage`, `…_unlisted_answers_go_back_to_the_caller_unretried`, `…_a_head_answer_has_no_body_…`, `…_every_request_presents_the_secret_including_the_result`, `…_a_refused_result_is_unexpected`, `…_the_default_socket_is_the_contract_path`; `stratum-report/tests/report.rs`: `e3b_19_the_report_rides_out_pod_auth_refused_and_a_gate_pause`, `e3b_19_a_507_reports_insufficient_storage_at_once`, `e3b_19_a_revoked_lease_ends_the_job_without_a_result` | ✓ Cut-off moved 60 s later (`> cut_off + CUT_OFF`): `…_no_retry_starts_later_…` and `…_a_retry_after_past_the_cut_off_…` fail. ✓ An empty 403 to a `HEAD` read as `not_granted`: `…_a_head_answer_has_no_body_…` fails. ✓ `pod_auth_refused` dropped from `RETRIED_503_CODES`: `retry.rs` no longer builds, because `…_every_retryable_answer_…` pins the contract's list |
| E3b.11b (SDK half) | `e3b_11b_a_flat_out_job_completes_through_429s_from_the_proxy_and_the_gate`; probe `e3b_11_the_flood_counts_every_answer` | Not retrying 429 fails it |
| E3b.8b (report and probe, unit half; end to end in wave 2) | `report.rs`: `e3b_8b_the_report_writes_its_period_once_and_reports_created`, `e3b_8b_a_manual_installation_writes_null_bounds`, `e3b_8b_an_empty_403_reports_not_granted`; `probe.rs`: `e3b_8b_each_refusal_case_sends_its_request_once`, `e3b_8b_other_pod_targets_a_different_owner`; `binaries.rs`: `e3b_8b_stratum_report_runs_from_its_environment_and_lease_dir`, `e3b_8b_stratum_probe_plan_mode_runs_each_step_and_writes_its_outcome`; `manifests.rs`: `e3b_5_*` (three) | ✓ `If-None-Match: *` removed from the report's `PUT`: eight report tests fail (the scripted pod refuses an unconditional write) |
| E3b.18 (report idempotency, unit half) | `e3b_18_an_existing_result_for_this_period_is_existing_and_left_alone`, `…_a_resource_for_another_period_or_unparsable_is_conflict`, `…_after_a_502_the_retry_is_the_same_conditional_put_and_finds_existing`, `…_the_pause_file_holds_the_write_until_it_goes`, `…_the_result_pause_holds_the_report_after_the_write`, `…_the_pause_ends_at_the_retry_cut_off` | Same mutation as above; matching on installation only (not period) fails the conflict case |
| E3b.21 (probe and report, unit half) | `e3b_21_a_withdrawal_during_the_pause_ends_the_job_before_any_write`, `e3b_21_the_head_loop_stops_at_the_first_refusal` (also checks `unix_ms` on every line) | Reading a `HEAD` 403 as `not_granted` makes the withdrawal test report a result |
| E3b.30 (SDK and report) | `env.rs` `e3b_30_a_malformed_secret_is_named_and_never_echoed`; `retry.rs` `e3b_30_the_secret_is_in_no_error_and_no_debug_output`; `binaries.rs` `e3b_30_a_missing_environment_is_named_and_exits_1` (a canary in `STRATUM_LEASE_SECRET` is not echoed), `e3b_8b_stratum_report_…` (the secret is in no output) | Echoing the value in `EnvError`'s `Display` fails the first and third |
| E3b.33 (static half: proxy, runner, jobs) | `stratum-e2e/tests/e2e/compose.rs`: `e3b_33_compose_networks_mounts_and_identity_match_contract`, `e3b_33_tenant_compose_runner_matches_contract`, `e3b_33_dockerfile_stages_build_what_exists`, plus 23 refusal cases new in 3b-2 (proxy on another network; proxy mounting `run`; pod on `proxy-gate`; node mounting the lease bridge; proxy mounting the runner bridge; proxy without `signer-app`; short-form bridge; `create_host_path: true`; literal bridge path; proxy forwarding to the member listener; runner with a network; runner as 65532; runner `depends_on`; writable cgroup slice; short-form daemon socket; literal socket path; runner lease bridge differing from the proxy's; a second tenant service; `VOLUME` in the report image; a binary not built; a binary no crate produces; a missing `COPY` source; registry list drift and test support in it) and the 3b-1 cases kept | Each refusal case is itself a mutation of the real file and must be refused. The module had 15 tests before; it has 40 now: 3 whole-file checks (2 new), 23 new refusal cases, 13 kept 3b-1 cases (two with their anchors moved to the new text) and the merge-key unit test |
| E3b.36, E3b.37 | — | Host trial only. The README and the two Compose files give the trial its commands and variables |

---

## Check results

Run with the target directory the prompt names.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-node-sdk -p stratum-report -- --check` | clean |
| `rustfmt --edition 2021 --check crates/stratum-e2e/tests/e2e/compose.rs` | clean |
| `cargo clippy -p stratum-node-sdk -p stratum-report --all-targets --locked -- -D warnings` | clean |
| `cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings` | nothing in `compose.rs`; the crate currently fails on dead-code warnings in `support/binaries.rs` (engineer B's file, unfinished) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-sdk -p stratum-report --no-deps --locked` | clean |
| `cargo test -p stratum-node-sdk -p stratum-report --locked --no-fail-fast` | 59 passed, 0 failed: SDK unit 8, `retry` 16, SDK doc 7; report `binaries` 5, `manifests` 3, `probe` 6, `report` 13, report doc 1 |
| `cargo tree -e normal -p stratum-node-sdk -p stratum-report --locked`, searched for `stratum-signer`, `stratum-store`, `stratum-gate`, `age`, `tokio`, `bollard` | no match: the SDK and the report link none of them |
| SDK request head against the real parsers (read, not run) | The gate's grammar (`stratum-gate/src/http.rs`) requires one `Host` of any value and accepts `Connection: close`; the proxy (`stratum-pod-proxy/src/handler.rs`) takes `Authorization: Bearer <secret>` exactly, refuses a query on the result route, and answers `HTTP/1.1` with `Content-Length`, the body left out on `HEAD`, which the SDK reads correctly |
| `cargo test -p stratum-e2e --test e2e --locked compose` | 40 passed, 0 failed |
| `deploy/registry-workspace.sh` run into a scratch directory | members are the ten internal crates; `stratum-node-core`/`-config` lose their path; `stratum-node-sdk` keeps its own |
| Docker image build | **not run** (no Docker here) |

---

## Not done

- **No image was built.** The four new stages, and the changed workspace stage, have not been through `docker build`. They are checked by reading and by `e3b_33_dockerfile_stages_build_what_exists`.
- E3b.8b, E3b.17, E3b.18 and E3b.21 end to end (wave 2) and E3b.33's `docker inspect`, E3b.36 and E3b.37 (host trial) are outside this part.
- **E3b.21's timing on the real daemon cannot come from the probe alone.** On the real tenant daemon a job's stdout is lost (logging off), and in plan mode the `head-loop` outcome cannot be written into the pod once the lease is revoked (the `PUT` is refused). The host trial's under-2 s evidence must come from elsewhere (the proxy's or the gate's logs, or the controller's audit times against the job's last admitted request). Under the fake engine (wave 2), stdout is kept and `unix_ms` gives the timing.

## Needs the lead

1. **The images cannot build until the release refresh.** The image workspace takes `stratum-node-core` and `-config` `=0.1.0-alpha.3` from crates.io, which lack the 3b-2 modules (manifest, installations, new error codes), and `deploy/Cargo.lock` has neither bollard nor the new crates. Both are fixed by wave 5 (publish `0.1.0-alpha.4`, then `deploy/refresh-lock.sh`); the host trial needs that done first, or a trial-only build against path dependencies.
2. **A `HEAD` error is unreadable by a job** (decision 3). If the proxy engineer or the contract wants a job to tell `lease_revoked` from other 403s on `HEAD`, it needs a header; the contract has none. The SDK is safe without it.
3. **`stratum-e2e` clippy** fails today on `support/binaries.rs` dead code (engineer B), not on `compose.rs`.
4. **README claims that depend on others**: the node's `/readyz` reporting the runner and the proxy (engineer F), and the proxy retrying `proxy.sock` with a backoff capped at 5 s (engineer C, contract). The controller's `--proxy-socket-dir` and `--runner-socket` flags exist now, as the Compose file uses them.
5. **The fake engine** (engineer B) should append `--lease-dir <dir>` after the image's own arguments; both binaries accept it in any position (the probe's flag is global), checked by running them.
6. **Contract inconsistency in the upgrade order.** "Deployment" lists the upgrade from Step 3a as "… start the upgraded node (schema 4); start the proxy; run the installer (once); start the tenant project". But the node now bind-mounts the runner bridge with `create_host_path: false`, as the plan (§3.8, §3.10) requires, so it cannot start before the installer has made that directory. The README upgrade sections (3a, 2 and 1) say so and put the installer first; the contract text should be corrected to match.
7. **Every command on `deploy/compose.yml` now needs the two bridge variables** (`:?` refuses otherwise), including the restore and purge one-offs. The README says to keep them in an env file. If the lead prefers the one-offs to work without them, the alternative is a default that points at a non-existent path, which `create_host_path: false` would still refuse at start.

---

## After reconciling with the proxy

The SDK (`crates/stratum-node-sdk`) and the probe (`crates/stratum-report`) were checked against the proxy as built. The checks covered the proxy's answer-writing code (`handler.rs`, `respond.rs`, and the gate's `relay` and `Conn::shutdown`, which the proxy uses), its report section "On a lease socket (for engineer H, the SDK)", and its "Needs the lead" item 4. The proxy was not edited. This section supersedes three earlier lines: the "transfer coding is refused" in "What other crates see"; the probe's "bad-secret … the contract fixes no answer"; and the check-results row on the SDK request head, which names only `Content-Length` answers, whereas a relayed answer may also be chunked.

### Differences found and fixed

| # | Difference | Fix | Test (failed before the fix) |
|---|---|---|---|
| 1 | **Chunked answers were refused.** The gate's `relay` re-frames a relayed body of unknown length as `Transfer-Encoding: chunked`. The SDK refused any transfer coding ("transfer coding not supported"), and `send` then retried the request until the cut-off. An empty chunked 403 from the pod server was therefore retried instead of becoming `not_granted`. | `http.rs` decodes `chunked`, and accepts no other coding. The field must appear once, its value `chunked` in any case. `gzip`, `identity`, `gzip, chunked`, `chunked, chunked` and two `Transfer-Encoding` fields are refused, and so is `Transfer-Encoding` beside `Content-Length`. Each chunk-size line holds at most 1 KiB of hex digits only (1 to 15 of them), so a leading `+`, `0x` or an empty size is refused. Extensions after `;` are ignored. The running total is checked against `MAX_BODY_BYTES` (16 MiB, the same cap as for `Content-Length`) with `checked_add`, before a chunk's data is read. Data must be followed by CRLF. Trailers are read and dropped, each line at most 16 KiB and all of them together at most 16 KiB. The end of the stream before the last chunk and its empty line is a protocol error. A `HEAD`, 1xx, 204 or 304 answer reads no body, whatever its framing. Two `Content-Length` fields are now refused; before, the first was used. | Unit tests in `http.rs`, fed by a scripted source that ends each read at a chosen boundary: `e3b_19_chunked_body_is_decoded_across_any_read_split` (every split point, and one byte per read), `e3b_19_chunked_zero_length_body_and_trailers_are_dropped`, `e3b_19_chunked_body_over_the_cap_is_refused_before_reading_it` (one chunk stating cap + 1; many chunks passing the cap; exactly the cap accepted), `e3b_19_malformed_or_truncated_chunks_are_protocol_errors`, `e3b_19_only_chunked_is_accepted_as_a_transfer_coding`, `e3b_19_a_head_answer_reads_no_body_whatever_its_framing`, `e3b_19_content_length_and_close_framing_are_unchanged`. Over the socket, in `tests/proxy_answers.rs`: `e3b_19_a_chunked_relay_is_decoded` (before: `GaveUp`) and `e3b_19_an_empty_chunked_403_from_the_pod_server_is_not_granted` (before: not `NotGranted`). |
| 2 | **A refusal sent before the body was lost.** The proxy answers 401, 403 `lease_revoked`/`outside_grant`, 405, 413, 429, 503 `busy` and `lease_expired`, and 503 `lease_starting` for a `claimed` lease, on the request head. It never reads the body. It then drains at most 1 MiB during a bounded linger and closes. When a `PUT` body is larger than that drain plus the socket buffers, the SDK's write fails with `BrokenPipe`, and `exchange` returned that error without reading the answer already waiting. `send` took it as a lost connection and retried until the cut-off. So a 413 retried a body that could never fit, and a wrong secret or a revoked lease did not end the job. | `exchange` reads the answer after a failed write, within the same deadline. If an answer parses, it is returned and classified as usual. If not, the write's own error stands, so a proxy that really went away is still retried. | `tests/proxy_answers.rs`, against a server that reads only the head, answers with the proxy's exact refusal bytes, and closes, while the client sends 8 MiB. `e3b_19_a_413_sent_before_a_large_body_reaches_the_caller_unretried` (before: `GaveUp { attempts: 122 }`) and `e3b_19_a_401_or_403_sent_before_a_large_body_ends_the_job` (`unauthorized`, `lease_revoked`, `outside_grant`; before: `GaveUp`). |
| 3 | **The probe had no expected answer for a wrong secret.** The proxy fixes one: 401 `unauthorized`. | `Refusal::BadSecret.expected()` is `(401, Some("unauthorized"))`. | `tests/probe.rs` `e3b_8b_each_refusal_case_sends_its_request_once` now asserts `expected_status` 401 and `expected_code` `unauthorized` for `bad-secret` (before: `Null`). |

### Checked, and already in agreement (no change)

These are pinned by `tests/proxy_answers.rs`, which uses the proxy's exact bytes:

- `e3b_19_the_proxys_retryable_refusals_and_their_retry_after` covers the table: 503 `lease_expired` (`Retry-After: 2`), `lease_starting` (2), `pod_auth_refused` (5), 502 `bad_gateway`, 504 `gateway_timeout`, and 429 `rate_limited` (here 45). They are retried after 2, 4, 8, 16, 30, then 45 s, because the SDK waits for the longer of the table and `Retry-After`. It also checks that each request arrives on its own connection with `Authorization: Bearer <64 lower-case hex>` and `Connection: close`, the exact form `secret_matches` strips and verifies.
- `e3b_19_busy_sent_before_a_large_body_is_retried_after_the_table` covers 503 `busy` (`Retry-After: 1`), retried after 2 s.
- `e3b_19_a_refusal_to_head_states_a_length_but_has_no_body` covers the proxy's refusal to `HEAD`: `Content-Length` with the body left out. It is read without waiting for a body. A 503 is retried and a 403 ends the job.

Other points checked against the proxy:

- **401 `unauthorized` ends the job** (`Verdict::Refused`). So do 403 `lease_revoked`, `outside_grant`, `key_disabled` and `outside_pod`: each has an error body, so none is mistaken for the pod server's empty 403.
- **408 `request_timeout` and 413 `payload_too_large` go back to the caller unretried** (`Verdict::Answer`, then `JobError::Unexpected` in the report). This is deliberate. Both refuse a misbehaving job, and a retry would repeat the same request. 405 `method_not_allowed`, 404 `not_found` and 400 `bad_request` are treated the same way.
- **One request per connection.** Every answer carries `Connection: close`, and the SDK opens a new connection for each request and each retry.
- **A protocol error is retried until the cut-off.** That covers an oversize or truncated body, a malformed chunk, or a refused coding. This was already the case for an oversize `Content-Length` and is unchanged. Such an answer cannot come from the proxy as built, and retrying is the conservative choice for an answer whose outcome is unknown.

### Decisions I took

1. **Trailers are read and dropped, not refused.** Each line holds at most 16 KiB and all of them together at most 16 KiB. The gate also drops them, and the proxy never sends any.
2. **Chunk extensions are ignored.** They sit within the 1 KiB line bound. Whitespace before `;` is allowed.
3. **After a failed write, any parsed answer wins**, not only one read after `BrokenPipe` or `ConnectionReset`. After a write timeout the deadline is already spent, so the read fails at once and the write's error stands. The one rule covers every case.

### The contract

"What a job sees" does not disagree with both sides. It is silent on the proxy's own 401 `unauthorized`, 408 and 413. The proxy's report raises this already ("Needs the lead" item 5), so no new item is added here. The SDK follows the proxy: 401 ends the job, as the contract's "401 relayed from the gate" row does, and 408 and 413 go back to the caller.

### Mutations (each tried, then the file restored and its SHA-256 compared with the copy)

| Mutation | Test that fails |
|---|---|
| The chunked total is not bounded by `MAX_BODY_BYTES` | `http::tests::e3b_19_chunked_body_over_the_cap_is_refused_before_reading_it` |
| Any single `Transfer-Encoding` value is taken as chunked | `http::tests::e3b_19_only_chunked_is_accepted_as_a_transfer_coding` |
| A failed write ends the exchange without reading the answer (the old behaviour) | `e3b_19_a_413_sent_before_a_large_body_reaches_the_caller_unretried`, `e3b_19_a_401_or_403_sent_before_a_large_body_ends_the_job` |

### Check results

| Check | Result |
|---|---|
| `cargo fmt -p stratum-node-sdk -p stratum-report -- --check` | clean |
| `cargo clippy -p stratum-node-sdk -p stratum-report --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-sdk -p stratum-report --no-deps --locked` | clean |
| `cargo test -p stratum-node-sdk -p stratum-report --no-fail-fast --locked` | SDK: unit 15, `proxy_answers` 7, `retry` 16, doctests 7. Report: `binaries` 5, `manifests` 3, `probe` 6, `report` 13, doctest 1. **73 passed, 0 failed.** Both `stratum-report` binaries pass their tests. |

### Not done

Nothing in this item is unfinished.

### Needs the lead

Nothing new. No file outside `crates/stratum-node-sdk` and `crates/stratum-report` was edited, apart from this report. Neither `Cargo.toml` nor `Cargo.lock` was changed.
