# Step 3b-3, fixes at the edge: gate, pod proxy, client

Date: 2026-12-05. Crates: `stratum-gate`, `stratum-pod-proxy`, `stratum-node-cli`. Contracts read: `docs/expectations/step-2.md` (the gate's decisions and their order, admission routes), `step-3a.md`, `step-3b.md` (tenant routes, the proxy, rate limits, the result route).

Status in one paragraph. All three defects are fixed with tests. The gate and the proxy pass every check against the tree as it stands at the end. The client passed every check, and the end-to-end test of defect D1 passed (9 of 9 in `step3b3_restore`), **before 21:20**. At 21:20 another engineer began a change that adds a required `node` field to four administrator request bodies in `stratum-node-core`, and from 21:24 edited `stratum-node-cli` for it (`src/application.rs`, `src/workspace.rs`, `tests/app.rs`, then `tests/workspace.rs`). I did not touch that work (§6.1). At my last run (21:30) the client's 300 tests pass and the end-to-end test of D1 passes again on the tree with their change; the client's clippy fails on two `too_many_lines` in test functions that change lengthened, neither of them mine (§4.3).

---

## 1. What other crates see

**Gate (`stratum-gate`).**

- Tenant routes (`/api/v1/catalogue`, `/api/v1/installations…`): a request whose signature does not verify at the gate is now **401 `unauthorized`** with `WWW-Authenticate: Nostr` (the pod route's refusal), where it used to be forwarded for the controller to refuse. Verification is over `<canonical origin><target as received>`, the method, and the gate's clock, exactly as on pod routes. A request that verifies is forwarded byte for byte as before: same target, same three header fields, same body.
- Tenant routes: **429 `rate_limited`** with `Retry-After` (seconds, at least 1) when the member's bucket or the node's is empty. Limits are constants, `stratum_gate::TENANT_RATE_LIMITS`: 30 a second per verified member, burst 60; 60 a second for the node, burst 120.
- Tenant routes: an event with a `payload` tag that is not the SHA-256 of the body sent is **401**. An event without a `payload` tag is not judged on its body by the gate; the controller still applies its own rule.
- Admission routes: only `notice`, `redeem`, `operation` and `confirm` are routes. Any other `/api/v1/admission/<name>` is **404** at decision 1 and is not forwarded.
- Admission routes: `notice` now has its own window of `limits.admission_requests_per_minute`, as `redeem` has; `operation` and `confirm` share one token bucket, 10 a second, burst 20 (`ADMISSION_SIGNED_RATE`, `ADMISSION_SIGNED_BURST`). Over a limit is 429 `too_many_requests` with `Retry-After`, the refusal `redeem` already had.
- Log: `requester` on a tenant-route line is set only after the signature verifies. New decisions: `bad_signature`, `payload_mismatch`, `tenant_rate_limited` on tenant routes.
- New public items: `TENANT_RATE_LIMITS`, `ADMISSION_SIGNED_RATE`, `ADMISSION_SIGNED_BURST`, `GateOptions::with_tenant_rate_limits` (tests only, as `with_pod_rate_limits` is). No wire shape another crate parses has changed.

**Proxy (`stratum-pod-proxy`).**

- `POST /_lease/v1/result`: **429 `rate_limited`** with `Retry-After` once a lease has sent 5 results, refilling one every 10 s (`RESULT_BURST`, `RESULT_REFILL_SECS`), decided before the body is read. `Retry-After` is the wait rounded up to a whole 10 s.
- A `resource` longer than 1024 bytes is **400 `bad_request`** and is not sent.
- A result whose canonical hash (`canonical_body_sha256`, so layout does not matter) already has a final answer for that lease is answered from the proxy: the same status, `Content-Type` and body the controller gave. The controller sees no request.
- What the controller receives for a result that is forwarded is unchanged.
- New public items: `RESULT_BURST`, `RESULT_REFILL_SECS`, `MAX_CACHED_RESULTS_PER_LEASE`, `MAX_CACHED_ANSWER_BYTES`.

**Client (`stratum-node-cli`).** No request it sends has changed shape. `app install --operation-id <id>` now accepts a create answered `active` (see §2.3) and, on that path and on the existing "consent was already recorded" path, sends one `GET` per granted container's ACL before it re-sends the consent. The final line on that path is now `installation <id>: active; consent was already recorded; <n> container ACL(s) read back as granted`, and the JSON report gains `"acls_read_back": <n>`.

---

## 2. Defects, changes, tests

| Defect | Change | Tests | Open, or changed in existing tests |
|---|---|---|---|
| **1a. Gate: unverified author on tenant routes** | `handler.rs` `tenant()`: after the existing refusals (proxy listener, application key, method, lease, claimed author not `active`), the event is verified with `verify_without_body` over the canonical URL; failure is the existing 401. `entry.requester` is set from the verified signer, not the claim. The 413 is decided from `Content-Length`; then tokens are taken (per member and node, all or nothing, through a second `PodRateLimiter`); then the body is read and compared with the event's `payload` tag when it has one. `forward_to_controller` is split into `controller_body_length` and `send_to_controller` so the body is read once, by the caller. `log.rs`: the module, `RouteClass::Tenant` and `Entry::requester` now say what is true | `tenant::e3b_6_an_unverified_author_is_refused_401_and_logs_no_requester` (broken signature on `GET` and `POST`, a signature for another path, for another method, from an hour ago: each 401, nothing at `tenant.sock`, `requester` null and the member's key absent from the line; the member's own request is then forwarded and logged as theirs). `tenant::e3b_6_a_body_that_is_not_the_one_signed_is_refused`. `tenant::e3b_6_tenant_routes_are_rate_limited_per_member_and_for_the_node` (five forged requests in A's name take none of A's tokens; A's third is 429 with `Retry-After: 1`; B is refused by the node's bucket with a token of their own left; only the admitted three are forwarded; a second later one is admitted) | No existing tenant test changed: all five pass as written, the unsigned and malformed cases still 403. Order chosen: the directory check of the *claimed* author stays before signature work (no verification for a key the node does not know, as decision 6 says); tokens come after verification so naming a member's key cannot spend their tokens. See §5.1, §5.2, §6.2 |
| **1b. Gate: unlimited admission routes** | `ratelimit.rs`: `AdmissionRoute` (the four names) and `AdmissionLimiter` (a window each for `notice` and `redeem`, one bucket for `operation` and `confirm`). `handler.rs`: `classify` admits only those names (404 otherwise, at decision 1); `admission()` limits every route | Unit: `ratelimit::tests::e2_15_every_admission_route_has_a_limit`. `admission::e2_15_only_the_served_admission_names_are_forwarded` (`status`, `redeem2`, `x`, `notice-2`, `operations` by `GET` and `POST`: 404, none forwarded). `admission::e2_15_every_admission_route_is_rate_limited` | **Two existing tests changed.** `app_keys::e3b_9_app_key_rules_and_proxy_listener` used `/api/v1/admission/status`, a name the controller does not serve, to show an application key is 403 on an admission route: it asserted the defect by accident, and now uses `operation`. `limits::redeem_is_rate_limited` keeps its assertion that `notice` answers 200 when `redeem` is over its limit; only its comment changed, from "other admission routes are not limited" to "has its own window". See §5.3 |
| **2. Proxy: no rate limit on the result route** | `limits.rs`: a result bucket per lease (the gate's `TokenBucket` at one token a second on a clock divided by 10, so no second bucket implementation) and up to 4 final answers per lease, at most 4 KiB each, dropped when the lease leaves the view (`poller.rs`). `handler.rs` `result_route`: length, reservation, **token**, body, lease again, parse, `resource` length, held answer, controller. An answer is held when it is 200, or 409 for a lease the view shows `started` or `ended`. `respond.rs`: `result_rate_limited` (the existing 429 code, a message that fits) | Unit: `limits::tests::e3b_11_a_leases_result_bucket_admits_five_then_one_every_ten_seconds` (including 5 + 300/10 = 35 over the 300 s an ended lease keeps its route), `limits::tests::e3b_11_cached_results_are_per_lease_bounded_and_dropped_with_the_lease`. Integration: `limits::e3b_11_the_result_route_admits_five_a_lease_then_429_before_the_body` (a started and an ended lease; the sixth is a head whose body is never sent, so the 429 can only precede the body; `Retry-After: 10`), `limits::e3b_11_a_result_and_its_retry_pass_and_repeats_do_not_reach_the_controller` (the result, then the same result laid out differently: both 200 with the same bytes, the controller heard one; a different result reaches it once and its 409 is then repeated by the proxy), `limits::e3b_11_a_claimed_leases_409_is_not_held`, `limits::e3b_11_a_400_from_the_controller_is_not_held` (added on the lead's note that the controller now answers 400 for a `resource` outside a write-granted container: two identical posts both reach the controller, and the same result is recorded once the controller accepts it), `limits::e3b_10_a_result_resource_over_1024_bytes_is_refused_and_not_sent` (1025 refused, 1024 forwarded) | **One existing test changed.** `requests::e3b_10_result_route_goes_to_the_controller_unsigned_with_the_socket_lease` ended by sending lease 1's recorded result again with the scripted controller set to 409, and expected 409. The real controller answers an identical resubmission with the stored acknowledgement, never 409, and the proxy now gives that acknowledgement itself; the test's last step now sends a different result, which still shows the controller's refusal relayed. See §5.4 |
| **3. Client: rerun after a recorded consent** | `app.rs` `install`: a create answered `active` is accepted when `--operation-id` was given (a create under a fresh ID cannot be a replay, and is refused as before). The installation is then read; it must be `active` with the application, schedule, workspace and application key this run names, else exit 7. New `verify_granted`: for each granted container the ACL is read and must hold the offered authorisation exactly and give the application no `Control`; a miss is exit 42 naming the container, and no consent is sent. Then the existing path: nothing written, the same consent re-sent for the node's answer, the slot and usable size printed, exit 0. `offered_authorisation` is factored out of `plan`. README: one paragraph | `workspace::e3b_28_a_create_replayed_as_active_completes_the_install_with_the_slot` (first run exits 45 after a recorded consent; the scripted node then answers the create `active`, as the real one does; the rerun exits 0, its last two lines are the "active" line and `workspace slot1: … bytes usable`, the ACL was read, nothing was written, one consent sent; the JSON report agrees). `workspace::e3b_28_a_create_replayed_as_active_is_refused_unless_it_is_this_runs_and_granted` (no operation ID: exit 7 as today; another schedule: exit 7; grant gone from the ACL: exit 42, no consent, no write). **End to end:** `step3b3_restore::e3b_28_the_same_operation_id_completes_the_install_after_a_runner_down_at_consent` passes, with the other eight in that file | No existing client test changed by me. `workspace::e3b_28_a_503_after_a_recorded_consent_keeps_the_grants_and_exits_45` still passes: its expected line is a prefix of the new one. The read-back now also runs on the older path that test covers (create answered `pending_consent`, installation `active`), which adds reads and no writes |

---

## 3. Why the earlier tests did not show these

- **D1:** the client's scripted node always answered a create `pending_consent`; the real controller answers a replayed create with the installation's current state. The "already recorded" branch sat behind an unconditional check for `pending_consent`, so it could be reached only against the script.
- **Result route:** the existing test's last step depended on the controller answering an identical resubmission 409, which the controller's own rule excludes.

---

## 4. Checks

`CARGO_TARGET_DIR` and `STRATUM_TEST_POD_SERVER` as briefed. Commands as in the common brief.

### 4.1 `stratum-gate` (final files, tree as it stood at the end)

| Check | Result |
|---|---|
| `cargo fmt -p stratum-gate -- --check` | exit 0 |
| `cargo clippy -p stratum-gate --all-targets --locked -- -D warnings` | `Finished`, no warning |
| `cargo test -p stratum-gate --locked --no-fail-fast` | 158 passed, 0 failed: unit 36, binary 1, `tests/gate` 106, `real_pod` 3, `wire` 5, doc 7 |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps --locked` | generated, no warning |

`tests/gate` was 101 tests before; 5 are new (3 tenant, 2 admission), plus 1 new unit test.

### 4.2 `stratum-pod-proxy` (final files, tree as it stood at the end)

| Check | Result |
|---|---|
| fmt check | exit 0 |
| clippy, all targets, `-D warnings` | `Finished`, no warning |
| tests | 50 passed, 0 failed: unit 11, binary 1, `canary` 1, `tests/proxy` 35, `umask` 1, doc 1 (run after the last edit) |
| docs | generated, no warning |

The docs and clippy were run again after the last documentation edit; the tests were last run before it (a doc comment only).

### 4.3 `stratum-node-cli`

| When | Check | Result |
|---|---|---|
| Before 21:20, my final `src/app.rs` | fmt check | exit 0 |
| | clippy, all targets | `Finished`, no warning (after one fix: an `assert_eq!` without a message in a test helper of mine) |
| | tests | every target passed: 51 unit; `app` 25, `config` 14, `export` 7, `key_files` 12, `lifecycle` 18, `membership` 7, `profile` 15, `round3` 20, `secrets` 2, `setup` 12, `sign_audit_backup` 15, `status_and_errors` 10, `tenant` 30, `url` 6, `workspace` 17, doc 39 |
| | docs | generated, no warning |
| | `cargo test -p stratum-e2e --locked --no-fail-fast step3b3_restore` | **9 passed, 0 failed**, 148 s, real binaries including this gate and proxy |
| 21:26, after the other engineer's edits began | fmt check | exit 0 |
| | clippy | **fails to compile test target `app`**: their `tests/app.rs`, mid-edit |
| | tests | 51 unit and every integration target pass except `workspace`: **13 passed, 4 failed**. The four are existing wipe and reinstate tests (`e3b_28_workspace_reinstate_prints_the_owner_and_generation`, `e3b_29_wipe_workspace_prints_the_result_and_maps_each_code`, `e3b_29_a_quarantined_slot_is_shown_then_wiped_on_the_slot_route_or_the_members`, `e3b_29_a_wipe_outlasts_the_ordinary_request_timeout`), which now meet the extra `/readyz` request and the `node` member. My two tests in that file pass |
| | docs | generated, no warning |
| 21:30, their last write to the client at 21:27 | fmt check | exit 0 |
| | clippy | **2 errors, both `clippy::too_many_lines` in test functions their change lengthened:** `tests/app.rs:997` `application_commands_approve_list_and_move_applications` (164 lines of 100) and `tests/workspace.rs:216` `e3b_29_a_quarantined_slot_is_shown_then_wiped_on_the_slot_route_or_the_members` (104 of 100). Nothing is reported in `src/` or in my tests |
| | tests | **300 passed, 0 failed** over every target (`workspace` 17 of 17) |
| | docs | generated, no warning |
| | `cargo test -p stratum-e2e --locked --no-fail-fast step3b3_restore` | **9 passed, 0 failed**, 87 s, on the tree with the `node` change |

A run of the whole end-to-end suite at 21:21 failed almost everywhere with one message, `the Stratum binaries build: error: could not compile stratum-node-cli (lib) due to 4 previous errors`: the four `missing field node` errors, between the `stratum-node-core` change and the client's adaptation. It says nothing about any test's subject. I did not repeat the whole suite once the tree built again (it does not finish inside the time one command may take here), so **the effect of the new gate limits on the rest of the end-to-end suite is not measured** (§6.3).

---

## 5. Plan questions and readings taken

1. **Which refusal for an unverified tenant request.** The brief says "the existing unauthenticated refusal". An event that parses and names an active member but does not verify gets the pod route's 401 (`bad_signature`). A request with no `Authorization`, or one that does not parse, keeps the 403 the existing test asserts, because the brief also says to keep every existing expectation that did not assert the defect, and those two cases forward nothing and log no requester either way.
2. **The limits for tenant routes.** The directory publishes `admission_requests_per_minute` and `max_pod_body_bytes` only; neither suits. I used constants and stated the reason in the rustdoc: the client sends at most three tenant requests for one command, so 30 a second per member covers a script running a command every 100 ms. These figures are a judgement, not a derivation as the pod limits are; they are generous on purpose so that polling in the end-to-end tests is not refused, and the lead may want them lower.
3. **Admission limits.** "Unauthenticated routes by the global admission limit" is applied to `notice` and `redeem`, each in its own window so that neither can close the other. `operation` and `confirm` could not use that figure: one joining client polls `operation` every 2 s for up to two minutes, about 30 a minute, which is the whole default. They share a bucket of 10 a second, burst 20. The gate verifies no signature on admission routes (the invited identity and a `reserved` member are not in the directory), so every admission limit is for the whole gate and anyone can use it up; that is the property `redeem`'s limit already had.
4. **What "terminal" means for a 409.** The controller answers 409 for a different result on a lease that has one, and for any result on a lease that is not current. A `claimed` lease is not current yet and becomes so, so its 409 is not held. For a lease the view shows `started` or `ended` neither cause can reverse, so the 409 is held. A 400 (a result whose fields do not fit) is not held: the brief names recorded and conflicting answers only; the bucket bounds repeats of it.
5. **Result `Retry-After`** is rounded up to a whole 10 s (never too short), a consequence of reusing the gate's bucket on a scaled clock.

**For the contract (the lead's to edit).** `step-3b.md`, "Tenant routes": "The controller verifies the signature itself" is still true but the gate now does too, and answers 401 and 429 there. "Rate limits at the gate": "Admission and tenant routes go to the controller and keep Step 2's limits" no longer describes them. `step-2.md`, the admission paragraph ("the rate limit on `redeem`") and E2.15. `step-3b.md`, the pod proxy's result route: the bucket, the 1024-byte `resource`, and the held answers.

---

## 6. Left open

1. **The `node` field, not mine and not touched.** When the client stopped compiling I looked at what the fix needed. It was not a mechanical one: the four commands did not read `/readyz`, so sending `node` meant a new request in each, a decision about `--expect-node`, and rewriting scripted-node tests. That is the client half of another engineer's change, so I left it and checked again later; by then its owner had made it. Two consequences for the lead: (a) my brief gave me the whole of `stratum-node-cli`, and another engineer was editing it at the same time, including `tests/workspace.rs`, where my two new tests are appended. After their last write to it (21:27) my tests were intact and passed. (b) `stratum-node-cli`'s diff holds their work as well as mine. Mine is `src/app.rs`, `README.md` (one paragraph under "Applications") and the last two tests and their helper in `tests/workspace.rs`.
2. **No replay record at the gate for tenant requests.** A valid signed tenant request can be sent again within its 60 s window; each copy is verified, takes a token and reaches the controller, which keeps its own replay record. The limit bounds it. Adding the gate's replay cache here would change what a client sees on a resend and was not asked for.
3. **End-to-end coverage of the new limits.** Only `step3b3_restore` ran on a building tree (twice, 9 of 9 each time). A test elsewhere that sends one member's tenant requests faster than 30 a second for more than two seconds, or more than five results on one lease within 10 s, would now meet a 429. I found none by reading (`nonce.rs`, `restart.rs` and the readiness poll send a handful), but reading is not a run.
4. **A member's bucket is spent by a request later refused for its body.** A validly signed request whose body does not match its `payload` tag takes a token before the body is read. Only the member can cause it.
5. **Not done:** the advisor review the workspace notes ask for before declaring done; no advisor tool was available in this session. The team message tool was not available either, so this file and the final reply are the delivery.

---

## 7. Needed from others

- **Whoever owns the `node` change:** the two `too_many_lines` errors in `stratum-node-cli`'s tests (§4.3, 21:30). They are in test functions that change lengthened; I left them, since that engineer may still be working there.
- **The lead:** a full end-to-end run once the tree builds (§6.3); the contract text (§5); a decision on the tenant figures (§5.2).

## 8. Housekeeping

No commit, stage, stash, branch or worktree (`git worktree list` shows the primary checkout only). No `Cargo.toml` or `Cargo.lock` change, no new dependency. No Docker, no SSH. Nothing written outside the three crates and this file. No cryptography written: the gate's verification is `stratum-node-core`'s `verify_without_body` and `Sha256Digest::of`, as the pod route uses.
