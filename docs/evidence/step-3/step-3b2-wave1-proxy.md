# Step 3b-2, wave 1, engineer C: the pod proxy

Date: 2026-12-05
Contract: `docs/expectations/step-3b.md` revision 2: "The pod proxy", "What a job sees" (proxy rows), "Enforcement" (proxy row), the proxy socket and lease socket wire shapes, the Revision 2 rows of "Contract changes".
Plan: `docs/evidence/step-3/step-3b2-plan.md` §2.1, §2.3, §3.3, §3.5, §3.8, §3.9, Q1, Q2, Q5, Q7, Q13, Q17, row C of §5.2, §7 risks 1 and 2.
Built on: `stratum_gate::wire` (wave 0, engineer 0c) for the grammar, body reads, response writes, lingering close, upstream exchange, relay and token buckets, used as they are with nothing copied; `stratum-work-wire` (wave 0, 0a) for the `proxy.sock` types, `LeaseId`, `LeaseSecret` and the view; `stratum_signer::client::AppClient`.

Scope: `crates/stratum-pod-proxy/**` only. No `Cargo.toml`, `Cargo.lock`, gate or signer file was edited.

---

## What other crates see

### Binary `stratum-pod-proxy`

| Flag | Default |
|---|---|
| `--controller-socket` | `/run/proxy/proxy.sock` |
| `--signer-socket` | `/run/signer-app/signer-app.sock` |
| `--gate` | `gate-proxy-listener:7462` (a `host:port` that is resolved again at each connection) |
| `--lease-dir` | `/run/leases` |

- There are no other flags. Clocks, limits and timeouts are replaced only through the library's test constructors.
- Logs go to standard error (`tracing` fmt). It stops on SIGTERM or SIGINT, exits 0 after a clean stop, and exits 1 if it cannot start.
- It refuses to start unless `--lease-dir` exists and is a directory.

### Library (`stratum_pod_proxy`)

```rust
pub fn start(options: ProxyOptions) -> Result<ProxyHandle, StartError>;   // call inside a Tokio runtime

pub struct ProxyOptions;
impl ProxyOptions {
    pub fn new(controller_socket: impl Into<PathBuf>, signer_socket: impl Into<PathBuf>,
               gate: impl Into<String>, lease_dir: impl Into<PathBuf>) -> Self;
    pub fn with_clock(self, clock: impl stratum_gate::wire::Clock + 'static) -> Self;
    pub fn with_limits(self, limits: ProxyLimits) -> Self;
    pub fn with_timeouts(self, timeouts: ProxyTimeouts) -> Self;
    pub fn lease_dir(&self) -> &Path;
}

pub struct ProxyHandle;                        // Drop stops the poller and accept loops; directories stay
impl ProxyHandle {
    pub fn boot(&self) -> stratum_work_wire::BootId;
    pub fn pod_auth_refused(&self) -> u64;     // cumulative
    pub fn lease_socket(&self, lease: &LeaseId) -> PathBuf;   // <lease dir>/<lease hex>/pod.sock
    pub fn bound_leases(&self) -> Vec<LeaseId>;
    pub async fn shutdown(self);
}

#[non_exhaustive] pub enum StartError { LeaseDir(io::Error), Random(RandomUnavailable) }

pub struct ProxyLimits {                       // Default = the contract's figures
    pub per_lease: usize,                      // 2 requests in flight per lease
    pub total: usize,                          // 16 in all
    pub body_budget_bytes: u64,                // 128 MiB
    pub key_rate: u32, pub key_burst: u32,     // 10/s, 20  (gate DEFAULT_PRINCIPAL_*)
    pub all_rate: u32, pub all_burst: u32,     // 20/s, 20  (gate DEFAULT_APP_KEYS_*)
    pub connections_per_socket: usize,         // 16 open connections per lease socket
}
pub struct ProxyTimeouts {                     // Default = the contract's figures
    pub head: Duration,          // 10 s (gate REQUEST_HEAD_TIMEOUT)
    pub stall: Duration,         // 10 s read and write stall on a lease socket
    pub body: Duration,          // 60 s whole body
    pub upstream: Duration,      // 60 s (gate UPSTREAM_TIMEOUT), gate and result route
    pub signer: Duration,        // 10 s (signer client DEFAULT_TIMEOUT)
    pub poll_wait_secs: u64,     // 30
    pub poll_deadline: Duration, // 45 s, the whole poll
    pub backoff_max: Duration,   // 5 s
    pub linger: Duration,        // 500 ms lingering close
}
pub const DEFAULT_CONTROLLER_SOCKET: &str; pub const DEFAULT_SIGNER_SOCKET: &str;
pub const DEFAULT_GATE: &str; pub const DEFAULT_LEASE_DIR: &str;
pub const POLL_WAIT_SECS: u64 = 30; pub const POLL_DEADLINE: Duration = 45 s;
pub const MAX_VIEW_LEASE_SECS: u64 = 300; pub const BODY_DEADLINE: Duration = 60 s;
pub const READ_STALL: Duration = 10 s; pub const POD_AUTH_RETRY_AFTER_SECS: u64 = 5;
pub const RECONNECT_BACKOFF_MAX: Duration = 5 s;
```

### On `proxy.sock` (for engineer E)

**`GET /internal/v1/leases?<LeaseViewQuery::to_query()>`**

- The request carries `Host: localhost`, `Connection: close` and no body.
  - `proxy` is this process's boot identifier.
  - `epoch` and `after` are the last revision that was applied *and* whose listed leases all have bound sockets. They are absent until the first such revision.
  - `wait` is 30.
  - `pod_auth_refused` is the cumulative count.
- Answers:
  - Only a 200 whose body is a `LeaseView` is used. Any other status is a failed poll: the proxy backs off, starting at 100 ms, doubling, and capped at 5 s.
  - One deadline of 45 s covers connect, send, head and body. The answer must arrive within it, so a parked poll must be answered within `wait` (30 s).
  - The view is rejected, and not applied, if `canonical_origin` is not exactly `http(s)://authority` with no path, or if a lease is listed twice.
- Rules for applying an answer:
  - The proxy applies a new epoch, or a revision at or above the one it holds.
  - The view's lease is the monotonic reading taken just before the poll was sent, plus `min(lease_secs, 300)`.
  - An answer that misses the deadline, by the real-time timer or by the injected clock, is discarded and renews nothing.
  - A failed poll never clears the view.
- After applying an answer, the proxy does these steps in this order, and only then sends the next poll:
  1. It swaps in the new view, so a revocation takes effect at once.
  2. It binds a socket for every listed lease that has none.
  3. It removes the directories of leases no longer listed.
  4. It advances `after`, but only if every listed lease now has a live socket. A bind failure holds `after` back and backs off; it never holds back the view swap.

**`POST /internal/v1/results`**

- The body is `serde_json::to_vec(&ResultReport)`. It is `JobResult::for_lease(<the socket's lease>)` re-serialised, so it is the canonical body.
- It carries `Content-Type: application/json` and a generated `Content-Length`.
- The proxy sends it once, with a 60 s bound on the response head.
- It relays the status, `Content-Type`, `Content-Length`, `ETag`, `Retry-After` and the body to the job, and nothing else.

### On the signer and the gate

- **Signer.** The proxy calls `AppClient::sign(app_pk, lease, method, url, payload)` through `spawn_blocking`, with a 10 s timeout.
  - `url` is `canonical_origin` followed by the parsed pod path.
  - `payload` is `Sha256Digest::of(body)` for a `PUT`, the empty body included, and absent otherwise.
  - The signer is called only after the body has been read and the lease checked a second time.
- **Gate.** One new TCP connection to `--gate` per request, sent once and never retried. The request is:
  - the request line `METHOD <pod path> HTTP/1.1`;
  - `Host: <authority of canonical_origin>`;
  - `Authorization: <the signer's answer>`;
  - the job's `Content-Type`, `If-Match` and `If-None-Match` (each occurrence), if present;
  - `Content-Length: <len>` for a `PUT` only, `0` included;
  - `Connection: close`;
  - the held body.

  Nothing else from the job is forwarded.

### On a lease socket (for engineer H, the SDK)

- **Path and modes.** The socket is `<lease dir>/<lease hex>/pod.sock`, which a job sees as `/run/stratum/pod.sock`. The directory is mode 0750 and the socket 0660; both modes are set with `chmod` after `mkdir` and after `bind`.
- **One request per connection.** Every answer carries `Connection: close`. A relayed body is re-framed: `Content-Length` when its length is known, chunked otherwise. A refusal to `HEAD` has no body.
- **Request.** A `Host` field is required by the grammar; any value is accepted and then dropped. Send `Authorization: Bearer <64 lower-case hex>` exactly.
- **Answers the proxy makes itself.** Each is a JSON `{"error":{"code","message"}}`:

| Status | Code | When | `Retry-After` |
|---|---|---|---|
| 400 | `bad_request` | grammar breach; any `?` on any target, an empty query included; result route without `Content-Length` or with a body that is not a `JobResult` (a `lease` member is refused) | — |
| 401 | `unauthorized` | secret missing, malformed or not this socket's lease's | — |
| 403 | `lease_revoked` | lease not in the view; pod route on an `ended` lease; past the lease deadline | — |
| 403 | `outside_grant` | path malformed (`%`, dot or empty segments), another owner's pod, an ACL, or in no granted container | — |
| 403 | `key_disabled`, `outside_pod` | the signer's refusal | — |
| 404 | `not_found` | any other target, including the result path by another method | — |
| 405 | `method_not_allowed` | not `GET`/`HEAD`/`PUT`/`DELETE`, or not declared for the governing container | — |
| 408 | `request_timeout` | body not whole within 60 s, or 10 s without a byte | — |
| 413 | `payload_too_large` | `Content-Length` above the view's `max_body_bytes`; a result above 64 KiB | — |
| 429 | `rate_limited` | key or all-keys bucket empty at the head | whole seconds, ≥ 1 |
| 502 | `bad_gateway` | gate or controller unreachable or broken off; signer unreachable or refusing otherwise | — |
| 503 | `lease_expired` | the view's lease has run out (every request, the result route included) | 2 |
| 503 | `lease_starting` | lease `claimed`; or the signer answered `no_window` | 2 |
| 503 | `busy` | per-lease, total or body-budget limit | 1 |
| 503 | `pod_auth_refused` | the pod server's own 401 | 5 |
| 504 | `gateway_timeout` | no response head within 60 s | — |

### Lease directories

- Bound for every lease in the view, whether `claimed`, `started` or `ended`.
- An existing directory is kept, so a running container's mount still reaches the socket and its inode does not change. A stale socket in it is unlinked and rebound.
- A lease entry that is not a directory, or a `pod.sock` that is not a socket, is refused and never deleted.
- A directory is removed when its lease leaves the view: the socket is unlinked, then the directory is removed with `rmdir`, never recursively.
- At start, after the first applied answer, lease-named directories absent from it are removed. Nothing else under the lease dir is touched.
- Directories are never removed on shutdown, on a failed poll, or when the view runs out.

---

## Decisions I took

1. **A bad secret is 401 `unauthorized`.** The contract names no code for it. This is the gate's code for an unauthenticated request, so the SDK's existing reaction to a 401 (exit) applies.
2. **A malformed pod path is 403 `outside_grant`, not 400.** This covers `%`, dot segments, empty segments and an upper-case owner. The contract's refusal for "a path not inside one of the manifest's containers" covers it, and every form is refused before the signer. A target that does not start with `/pods/` is 404.
3. **The longest granted container governs.** Manifest validation allows nested containers (`a/` and `a/b/`), so the innermost grant decides the method. The container path itself counts as inside it (a `GET` of `reports/` is allowed).
4. **A lease past its `deadline` is 403 `lease_revoked`.** The proxy enforces the deadline itself (contract, "What a job sees"). `lease_expired` keeps its one meaning: the view's lease has run out.
5. **Signer refusals:**
   - `key_disabled` becomes 403 `key_disabled`.
   - `outside_pod` becomes 403 `outside_pod`.
   - `no_window` becomes a retryable 503 `lease_starting`, because a signer restart closes every window until the controller reopens it.
   - An unreachable signer, or any other refusal, becomes 502 `bad_gateway`, logged as a fault.
6. **Upstream failures use the gate's codes:** a timeout is 504 `gateway_timeout`, anything else 502 `bad_gateway`. Both are retryable in "What a job sees".
7. **How a pod-server 401 is recognised:** status 401, `WWW-Authenticate` exactly `Nostr realm="Solid"`, and an empty body. Any other 401 is relayed through the allow-list and logged at error.
8. **The order of checks** is grammar, view lease, lease presence, secret, a query (400 on any target, the result route included, as the brief's "any query refused 400" says), dispatch, lease state, method, path, method within the grant, size, buckets, reservation, body, second check, signer. Buckets come before reservations, so a request refused `busy` has spent a token. Both still refuse before the body and before the signer.
9. **A per-socket cap of 16 open connections, closed unread beyond it.** This sits in addition to the contract's 2 and 16 requests in flight. It bounds connections that are still sending their head, which the in-flight counts (taken after the head) do not cover.
10. **The result route:**
    - It counts toward concurrency and the body budget, but not toward the buckets, which count signed requests.
    - `Content-Length` is required.
    - It is served on `claimed`, `started` and `ended` leases. The controller decides, and answers 409 for a lease that is not current.
11. **One request per connection, `Connection: close` always.** The contract is silent, and this is the simpler choice.
12. **Directories are removed at once** when a lease leaves the view. This follows Q13 and the contract's Revision 2 row, not §2.3's "300 s after", which the Q13 decision superseded. The lease view itself keeps `ended` leases for 300 s.
13. **The poll deadline is 45 s**, mirroring the gate's `POLL_DEADLINE`, which is `pub(crate)` (see "Needs the lead"). It is checked both by the real-time timer and on the injected clock.
14. **Retry-After** is 2 s for `lease_expired` and `lease_starting` and 1 s for `busy`. The contract gives only `pod_auth_refused`'s 5 s.
15. **Before any view is held,** every request is 503 `lease_expired`. In practice no socket exists before the first view anyway.
16. **Token buckets** are kept only for keys present in the current view. A key that returns starts with a full bucket.
17. **`start` is synchronous.** It spawns the poller on the caller's runtime.
18. **What is logged:** the lease ID, the status and the code. The parsed request head, which holds the bearer secret, is never passed to a log macro or put in an error. The canary test enforces this.

---

## Expectations

Each mutation was applied in place, its test run, and the file restored from a copy and compared byte for byte (`cmp`). Every mutation listed was **tried**.

| ID | Tests | Mutation that fails them |
|---|---|---|
| E3b.10: secret on the wrong socket | `requests::e3b_10_secret_on_the_wrong_socket_is_refused` (lease 1's secret on lease 2's socket, none, wrong, upper-case, an extra space, a `Nostr` scheme; signer and gate hear nothing) | **M1**: check the secret against any lease in the view, not the socket's own. The test fails (201 instead of 401). |
| E3b.10: path outside the grant | `requests::e3b_10_a_path_outside_the_grant_is_refused`: no container, the pod root, a lookalike prefix, another owner, `%2F`, `%2e%2e`, `..`, `.`, `//`, an upper-case owner, a query, an empty query, a query on another route, other routes | **M5**: a lexical prefix test on the raw target, with no `PodPath` parse. The test fails (encoded and dot forms reach the signer). |
| E3b.10: write to an ACL target | `requests::e3b_10_a_write_to_an_acl_target_is_refused`: `x.acl`, `reports/.acl`, `reports.acl`, the root ACL, a read of an ACL | **M3**: drop `is_acl()`. The test fails. |
| E3b.10: method outside the grant | `requests::e3b_10_a_method_outside_the_grant_is_refused` (DELETE, PUT on read-only, HEAD, POST, PATCH); `requests::e3b_10_the_longest_granted_container_governs` | **M4**: skip `grant.allows`. The test fails. |
| E3b.10: revoke between head and body | `requests::e3b_10_revoke_between_head_and_body_is_refused_before_signing` (the head passes; a new view drops the lease; the body then arrives; 403 `lease_revoked`, signer and gate untouched) | **M2**: remove the second check. The test fails. |
| E3b.10: job-supplied Authorization or Host | `requests::e3b_10_a_job_supplied_authorization_or_host_never_reaches_the_gate` (a `Nostr` Authorization is 401; a job's Host is replaced and absent from the gate's bytes, as are the secret and `Bearer`; duplicate Host, `Transfer-Encoding` and `Upgrade` are 400) | **M6**: forward the job's Host. The test fails. **M16**: forward the job's `Authorization` beside the signer's. The test fails: the gate double's own grammar refuses the duplicate `Authorization`, so nothing is recorded, and without that the check that the secret is absent from the gate's bytes would fail. |
| E3b.10: forwarding, signing, relay | `requests::e3b_10_put_is_signed_after_the_body_and_only_the_stated_fields_go_either_way` (the exact set of header names at the gate, the generated length, the signer's body; the relayed fields allow-listed); `…_get_has_no_payload_and_no_length_and_an_empty_put_has_both`; `…_lease_state_body_and_size_refusals` (claimed 503, ended 403, past deadline 403, body on GET or DELETE 400, oversize 413, PUT without length 400); `…_a_body_slower_than_the_deadline_is_408`; `…_a_job_that_stalls_its_body_is_408`; `…_signer_refusals_are_not_forwarded`; `…_an_unreachable_signer_or_gate_is_502_and_nothing_is_retried`; `…_a_gate_that_never_answers_is_504_after_the_upstream_bound`; `…_result_route_goes_to_the_controller_unsigned_with_the_socket_lease` (lease from the socket, an `ended` lease serves only the result, a `lease` member, a non-result and a query on the result route are 400, over 64 KiB is 413, the controller's 409 is relayed, nothing signed or sent to the gate) | Not separately mutated. These assert exact fields and statuses. |
| E3b.10: the two 401s | `requests::e3b_10_pod_server_401_is_503_pod_auth_refused_and_counted_and_gate_401_is_relayed` | **M13**: relay the pod server's 401 unchanged. The test fails. |
| E3b.11 | `limits::e3b_11_per_lease_and_total_limits_answer_busy_before_the_body` (a head that declares a body it never sends gets `busy`); `…_a_reservation_lasts_until_the_gate_exchange_ends_not_the_job` (the job disconnects while the gate holds; still busy until the exchange ends); `…_the_body_budget_answers_busy_before_the_body`; `…_a_lease_socket_caps_its_open_connections`; unit `limits::e3b_11_reservations_hold_per_lease_total_and_budget` | **M11**: do not count requests per lease. The per-lease test fails. |
| E3b.11b | `limits::e3b_11b_buckets_refuse_beyond_10_a_second_per_key_and_20_in_all` (manual clock: a burst of 20; a 429 with `Retry-After: 1` before the body; the all-keys bucket refuses key 2; 1 s refills 10 per key and 20 in all; signer calls are exactly the admitted ones); unit `limits::e3b_11b_per_key_and_all_keys_buckets_are_taken_together` | **M12**: the buckets never refuse. The test fails. |
| E3b.12 (proxy half) | `view::e3b_12_with_the_controller_stopped_requests_continue_until_the_lease_runs_out` (201 at +299 s, `lease_expired` at +300 s, the result route too); `…_the_lease_runs_from_the_sending_of_the_poll_not_the_answer` (answer 40 s after its poll; expiry at +300 s from sending); `…_a_late_answer_is_discarded_and_renews_nothing` (every answer later than a 600 ms deadline: none applied, no poll reports the revision, the view runs out at +300 s; a timely answer is applied again); `…_an_answer_late_by_the_clock_is_discarded_too`; `…_a_socket_is_bound_before_the_poll_that_reports_its_revision` (the controller double lists the sockets present when the reporting poll arrives); `…_directories_follow_the_view_and_only_stale_ones_go_at_start`; `…_a_restarted_proxy_rebinds_at_the_same_path_with_a_new_boot` (same inode, new boot, no applied revision on its first poll); unit `view::e3b_12_*` (3) | **M8**: lease from the answer, not the sending, fails `…_runs_from_the_sending…`. **M9**: no clock check of the deadline fails `…_late_by_the_clock…`. **M10**: real-time deadline ×10 fails `…_a_late_answer_is_discarded…`. |
| E3b.33 (proxy: socket modes) | `tests/umask.rs` `e3b_33_lease_directory_0750_and_socket_0660_under_umask_077`; unit `sockets::e3b_33_*` (3: modes, inode kept, non-socket and non-directory refused, only lease-named directories listed) | **M14**: no `chmod` after `bind`. **M15**: no `chmod` after `mkdir`. Each fails the umask test. |
| E3b.35a (proxy) | `requests::e3b_10_pod_server_401_…` asserts that the next poll carries `pod_auth_refused=1` | Covered by M13: with no translation there is no count. |
| E3b.30 (proxy: secret) | `tests/canary.rs` `e3b_30_the_lease_secret_is_in_no_log_line_answer_or_upstream_byte` (global TRACE subscriber; 14 flows covering a wrong secret, an upper-case secret, each refusal, a relayed write, the result route, a bad result, a grammar breach, both 401s, a signer refusal and a revocation; asserts the capture holds the expected lines and no canary appears in logs, answers, or the gate's, signer's or controller's bytes) | **M7**: log `?head` on a bad secret. The test fails. |

---

## Check results

Run with this part's own target directory.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-pod-proxy -- --check` | clean |
| `cargo clippy -p stratum-pod-proxy --all-targets --locked -- -D warnings` | clean |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-pod-proxy --no-deps --locked` | clean |
| `cargo test -p stratum-pod-proxy --no-fail-fast --locked` | lib 9, bin 1, `canary` 1, `proxy` 29, `umask` 1, doctest 1: **42 passed, 0 failed**. The whole suite was run 3 times with no failure. |
| Mutations | 16 tried (M1 to M16); each failed its named test; every file was restored and compared identical |

Size: 2,086 lines of source (`src/`), about 2,500 lines of tests.

---

## Not done

- Nothing in this part is unfinished.
- What the brief puts in later waves stays there:
  - wave 2: the real signer, gate and pod server, and E3b.11's member write during a flood;
  - engineer H: E3b.33's Compose and mount half;
  - engineer F: E3b.35a's `/readyz` field;
  - engineer E: E3b.12's controller half.
- One path has no test of its own: a relay cut short because the job stops reading. The gate's `relay` and its `caller_stall` handle it, and they are tested in the gate's `tests/wire.rs`.

## Needs the lead

1. **Not blocking: `stratum_gate::wire` could export `POLL_DEADLINE`.** It is `pub(crate)` in `poller.rs`. The proxy mirrors it as its own `POLL_DEADLINE` (45 s). If the gate's value changes, the two diverge silently.
2. **Not blocking: unused dependencies in `crates/stratum-pod-proxy/Cargo.toml`.**
   - Declared in wave 0 and not used: `anyhow`, `getrandom`, `hex`, `sha2`, `subtle`, `zeroize`, plus dev `base64` and the `testing` feature of `stratum-work-wire`.
   - `rustix` is used only by `tests/umask.rs`, so it could be a dev-dependency.
   - These can be pruned at the next lock change.
3. **For engineer E (controller `proxy.sock`):**
   - Answer a parked poll within its `wait`; the proxy abandons a poll after 45 s.
   - Any non-200 status is a failed poll for the proxy, including the refusal of a replaced boot.
   - The proxy's first poll after a restart has no `epoch` or `after`.
   - A result report arrives as the canonical serialisation, so `canonical_body_sha256` over the parsed body equals the SHA-256 of the bytes.
4. **For engineer H (SDK):**
   - The lease-socket answer table above, including 401 `unauthorized` for a bad secret (exit), 502 and 504 (retry), and the `Retry-After` values.
   - One request per connection.
   - Answers may be chunked.
5. **Contract text.** "What a job sees" does not list the proxy's own 401 `unauthorized`, 408 or 413. They are refusals of a misbehaving job, and Decision 1 explains the 401. Worth one line in the next revision.
