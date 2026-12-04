# Step 3a review fixes: `stratum-gate` (R11 to R16, R47 to R49)

Date: 4 December 2026. Scope: `crates/stratum-gate` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-3a-code-review.md](../../expectations/step-3a-code-review.md); the contract is [step-3a.md](../../expectations/step-3a.md), revision 4.

**Wire changes other crates may see, stated first:**

1. **R16.** A refusal of a `HEAD` request no longer carries the JSON body. Status and fields are unchanged, `Content-Length` included. This applies on every route, not only the profile route. `stratum-node-cli` already expects this: `export.rs`, `verify` says "A `HEAD` refusal has no body to name its reason". The e2e `HEAD` checks compare status and fields only (`e2e/profile.rs`), and the e2e client reads an answer up to end of stream. No other crate's code changes.
2. **`GateHandle::body_bytes_reserved()`** is a new public method. It is additive and documented with an example. No existing public signature changed. The crate is `publish = false`.
3. The wire code for an expired lease is **unchanged** (`gate_unavailable`; see R14). The crate rustdoc for decision 3 now says so ("503 `gate_unavailable`, logged as `lease_expired`") rather than "503 `lease_expired`".

## Outcome

| Finding | Verdict | Test | Failing first / mutation |
|---|---|---|---|
| R11 | Confirmed; no code fix; **needs the lead** | (none possible over a socket) | — |
| R12 | Confirmed; **fixed** (stricter: checked twice, against the directory held at each point) | `profile::r12_owner_removed_during_the_exchange_is_404`, `profile::r12_lease_running_out_during_the_exchange_is_503` | Both failed before the fix: 200 and the card, instead of 404 / 503 |
| R13 | Confirmed; **fixed** | unit `directory::tests::r13_the_lease_clock_is_read_under_the_lock` | Failed before the fix: `left: [false, false]`, `right: [true, true]` |
| R14 | Confirmed (code and contract wording disagree); code kept; **needs the lead** | `suspension::e3a_3_expired_lease_is_503_not_403` (unchanged) | — |
| R15 | Confirmed; **fixed** | covered by the existing profile tests, which still pass; no socket-level failing test is possible (see below) | — |
| R16 | Confirmed; **fixed** on every route | `profile::r16_refusals_of_head_carry_no_body` | Failed before the fix: `HEAD` 404 carried the 56-byte JSON body |
| R47 | Confirmed; **test repaired** | `common::send_split` (now waits on the gate), extra decision / `bytes_in` assertions | Two mutations, below |
| R48 | Confirmed; **tests repaired** | `profile::e3a_14_default_deadline_is_10_s_and_every_slot_comes_back`; `common::send_raw` | Three mutations, below |
| R49 | Confirmed; **tests repaired** | `profile::e3a_12_profile_is_served_…`, `profile::e3a_12_every_refusal_is_the_same_404`, both now for `GET` and `HEAD` | Three mutations, below |

There are no new dependencies and no `unsafe`. No cryptography was written. Every new item has rustdoc.

## Failing first: the run before any fix

Only the tests had changed, plus the `State` signatures, which take `&dyn Clock`. In this first form the clock was still read before the lock, as before. Output of `cargo test -p stratum-gate --no-fail-fast`:

```
test directory::tests::r13_the_lease_clock_is_read_under_the_lock ... FAILED
  left: [false, false]
 right: [true, true]
test result: FAILED. 30 passed; 1 failed
test profile::r16_refusals_of_head_carry_no_body ... FAILED          (HEAD 404 had the {"error":…} body)
test profile::r12_owner_removed_during_the_exchange_is_404 ... FAILED (got "HTTP/1.1 200 OK … <card>", not the 404)
test profile::r12_lease_running_out_during_the_exchange_is_503 ... FAILED   left: 200, right: 503
test result: FAILED. 79 passed; 3 failed
real_pod: ok. 3 passed
```

The repaired R47, R48 and R49 tests passed against the unfixed code, as expected: those findings are about tests that could not fail. Each one's evidence is a mutation, listed in its own section.

## Per finding

### R11: a signed read is not looked at again after the lock. Confirmed; needs the lead

- `take_permit` re-checks a read under the lock and returns `None`. The exchange then runs in a spawned task with no further look at the directory.
- Any design that checks and then sends has this window. The contract permits it: "a read already forwarded, runs to its end".
- The window cannot be closed from the gate. It can only be moved, and narrowing it to the connect is microseconds on a local socket.
- **Needs the lead:** say in the contract (gate decisions, after decision 9) that "a read counts as forwarded once it has passed the re-test under the permit lock".
- **Option, not made:** the gate could test the directory again once the pod server's answer head is in, and withhold the relay for a read whose requester or owner was suspended meanwhile. That is what R12 now does for the profile.
  - For signed reads it would contradict "runs to its end", and it could not stop a body already being relayed.
  - So it is left for the lead to choose.

### R12: the unsigned profile read judged the owner against a snapshot. Confirmed; fixed

- **Claim:** `profile` tested `serves_profile` on the directory cloned at the start of `handle`.
- **Fix (the stricter reading):** a new `State::profile_check(clock, owner)`. Under the directory lock, with the clock read once the lock is held, it tests in this order:
  1. a directory is held (else 503 `no_directory`);
  2. the lease is current (else 503, decision `lease_expired`);
  3. the owner is `provisioned`, `active` or `suspended` in the directory held now (else the same 404 as a private card, decision `profile_owner_not_member`).
- `profile()` runs this check at two points:
  - **Before forwarding**, ahead of the slot, so a stranger still gets 404, not 503, while 32 reads are in flight.
  - **Again once the card is in, before writing it.**
- The first point closes the finding's window. The second goes beyond it: a removal, an unknown state or the end of the lease that lands during the exchange (which can run for up to 10 s) withholds the card. This applies the lead's rule that an expired lease serves nothing from pods, the profile included.
- **What a legitimate reader loses:** nothing that is still theirs. A read that straddles the owner's removal gets the stranger's 404 instead of a card the node no longer vouches for. A read that straddles the end of the lease gets 503, as any pod request would a moment later. Suspension does not withhold the card, because a suspended owner still passes the check.
- **Tests:** in each, the upstream holds the answer; the change is made while it is held; then the answer is released.
  - The owner is removed during the exchange: the stranger's 404, byte for byte, with decision `profile_owner_not_member`.
  - The lease runs out during the exchange (controller stopped, clock T0+299 to T0+300): 503, with decision `lease_expired`.
  - Before the fix, both were 200 with the card.

### R13: the lease clock was read before the lock. Confirmed; fixed

- **Fix:** `State::lease_current`, `State::take_permit` and the new `State::profile_check` take `&dyn Clock`. Each reads `monotonic()` after `self.lock()`. These are crate-private methods; no public signature changed.
- Decision 3, the re-test after the body and the profile check all go through these methods.
- The poller's `sent` reading stays where it was, before the poll is sent. That is the contract's rule ("the lease runs from the sending of the poll"), and it is the conservative direction: the lease can only be shorter.
- **Test:** `r13_the_lease_clock_is_read_under_the_lock` uses a probe clock. Each time it is read, it records whether the state mutex is held at that moment (`try_lock` gives `WouldBlock`).
  - Before the fix the readings were `[false, false]`; after it, `[true, true]`.
  - The before state was exactly the old ordering (read, then lock), so the failing run is also the mutation.

### R14: the wire code for an expired lease. Confirmed; code kept; needs the lead

- The gate answers 503 with code `gate_unavailable` and logs decision `lease_expired`. Step 2 did the same, and the Step 2 fix report says so.
- The contract's "503 `lease_expired`" (E3a.3, gate decisions) reads like a wire code. But `lease_expired` is not in the contract's list of new error codes (`suspended`, `archive_required`, `pod_data_present`). It is not in `ErrorCode`, and the CLI does not map it.
- Sending it would put an unregistered code on the wire. It would also move the CLI's exit status from 26 (`gate_unavailable`) to 21 (unknown code). So the code is kept.
- **Needs the lead:**
  1. Contract wording: in E3a.3 and the gate decisions, "503 `gate_unavailable` (decision `lease_expired`)".
  2. Correct `e2e-build.md` line 58, which says the gate sends `lease_expired`.
  3. Correct the gate build report's line 49, which does the same.
- If the lead prefers the code on the wire instead, the change is:
  - a `LEASE_EXPIRED` constant in `stratum-node-core`'s `ErrorCode` (503);
  - `Refusal::lease_expired` using it (one line);
  - the contract's error-code list;
  - a CLI exit mapping;
  - in this crate, the code assertions in `e3a_3_expired_lease_is_503_not_403` and `directory::lease_is_tested_again_once_the_body_is_in`.

### R15: profile refusals were written outside the deadline and after the slot was freed. Confirmed; fixed

- **Fix:** `profile()` now writes every outcome itself, inside one deadline taken when the gate takes the request up as the profile read. The outcomes are:
  - the owner 404;
  - the busy 503;
  - the upstream 404 and 503 `pod_unavailable`;
  - the post-answer refusals of R12;
  - the 200.
- Each write runs under `timeout_at(deadline, …)`, still with the per-write stall timeout. A slot, once taken, is held until the answer is written (`drop(slot)` after the write).
- A write that misses the deadline closes the connection. It is logged as `profile_timeout` with no status, as a timed-out fetch already was. There is still exactly one log line per request; `e3a_14_one_log_line_per_profile_request` passes unchanged.
- `PROFILE_DEADLINE`'s rustdoc and the crate's "The profile read" section now say "until its answer, served or refused, is written".
- **What a legitimate reader loses:** nothing. A reader that reads its answer gets it in milliseconds.
- **Why no failing-first test:** a refusal is about 150 bytes. It always fits in the kernel's send buffer, so a client that never reads cannot make the gate's write block, and the old and new code behave the same over a socket.
  - Showing the difference would need `profile()` to run over an in-memory stream. Today it takes `Conn<TcpStream>`, and making the handler generic over the stream is a larger change than the finding warrants.
  - The fix is structural, and the existing profile tests (404 identity, `pod_unavailable`, timeout, one log line) pass against it.

### R16: refusals carried the JSON body for `HEAD`. Confirmed; fixed on every route

- **Fix:** a private `Framing` enum (`WithBody`, `HeadOnly`), chosen from the parsed method. `Refusal::encode(framing)` leaves the body out for `HEAD` and keeps `Content-Length` at the body's length, so the fields are exactly those of the `GET` refusal.
- Grammar errors, where no method was parsed, keep the body.
- It applies on every route, which is the stricter reading: a `HEAD` answer never has a body.
- **What a legitimate reader loses:** the JSON `error.code` on a `HEAD` refusal. The status is unchanged. The CLI already handles this (`export.rs` asks a follow-up request when a `HEAD` is 403). Its HTTP client, `ureq` 3.5 over `ureq-proto` 0.7.1, never reads a body for a `HEAD` response whatever the status (`response_body_allowed`), so the 56 bytes the gate used to send were never read, and their absence cannot cut a read short.
- **Test:** `r16_refusals_of_head_carry_no_body`. For four refusals, the `HEAD` answer must equal the `GET` answer's head byte for byte, with no body:
  - a stranger's card (404);
  - an unsigned neighbour (401);
  - `profile//card` (400);
  - a signed request to a suspended owner (403).
- **Two existing tests adjusted.** They read the JSON code from a `HEAD` refusal, which no longer exists:
  - `suspension::e3a_3_suspended_member_is_refused_in_both_directions`: for `HEAD` it now asserts 403, an empty body and a `suspended_*` log decision.
  - `profile::e3a_13_raw_byte_refusal_table`: for the `HEAD` row it now asserts the status and an empty body.
- **Needs the lead:** E3a.3 says "403 `suspended`" for each method, `HEAD` included, and E3a.13 lists a `HEAD` refusal. For `HEAD`, "`suspended`" can only be the log decision, not a code on the wire. A wording note, no change to behaviour.

### R47: the mid-upload tests waited on a timer. Confirmed; tests repaired

- **Signal:** `send_split(&Harness, …)` no longer sleeps 250 ms. It waits until `GateHandle::body_bytes_reserved() > 0`.
  - The gate reserves the body only after every decision on the head, the quota test included, and immediately before reading the first body byte.
  - So `between` (the revision or the clock step) always lands after the head was judged.
  - All eight callers (two in `decisions.rs`, one in `directory.rs`, five in `suspension.rs`) send a 10-byte body.
- **Assertions:** each case now asserts something only the after-body path produces.
  - B into A's pod, and the E3a.24 owner-became-unknown case, now assert decision `suspended_after_body`. A into B's pod and B's own upload already did.
  - The quota mid-upload case logs `over_quota` on both paths, so it now asserts `bytes_in` equals the whole request (head and 10 body bytes).
- **Mutation 1** (`send_split` runs `between` before writing the head, as on a slow runner): six tests fail.
  - `slow_duplicate_…`
  - `e3a_6_own_upload_…`
  - `e3a_6_upload_into_and_from_…`
  - `e3a_21_quota_flag_landing_mid_upload_is_507` (on the `bytes_in` assertion; its status and decision assertions passed)
  - `lease_is_tested_again_…`
  - `e3a_24_…`
  - The control `slow_upload_still_fresh_is_forwarded` still passes.
- **Mutation 2** (only B's upload into A's pod has its suspension applied before the head is sent): `assert_suspended` passes, since decision 6 gives 403 `suspended`, and the new decision assertion fails. Before the repair, this case passed for the wrong reason.

### R48: the 10 s bound, slot recovery and `send_raw`. Confirmed; tests repaired

- **New test** `e3a_14_default_deadline_is_10_s_and_every_slot_comes_back`, with default options:
  - 32 reads are held upstream. Each is closed with no answer between 9.9 s and 11.5 s after it was sent.
  - Then 32 more are held: the upstream sees all 64. The 33rd is 503, decision `profile_busy`.
  - On release, the 32 complete with 200.
  - It takes about 10.2 s of wall time. That is the deadline itself; tokio's paused clock does not mix with real sockets.
- **`send_raw`** now panics if the gate neither closes within 10 s nor ends the connection cleanly. Before, it returned whatever it had read, so "closed with no answer" passed against a gate that never closed.
- **Mutation `PROFILE_DEADLINE = 3 s`:** the new test fails ("not before the 10 s deadline").
- **Mutation `mem::forget(slot)` on the timeout path:** the new test fails (63 upstream, not 64).
- **Mutation: the timeout path keeps the connection open.**
  - `e3a_14_one_log_line_per_profile_request` fails in the new `send_raw` ("did not close within 10 s").
  - The same mutation with the old `send_raw` restored: the test **passed**. That shows the hole the finding names.

### R49: the profile matrices ran for `GET` only. Confirmed; tests repaired

- Both matrices now run once per method.
  - **Served matrix:** for `provisioned`, `active` and `suspended`, the fields, the `GET` length, no body for `HEAD`, and forwarded as the same method.
  - **Refusal matrix:** 8 upstream refusals, a removed owner and an unknown state. Each method is compared byte for byte with its own stranger reference, since after R16 the `HEAD` 404 has no body.
- **Mutation: `HEAD` skips the owner test.** The refusal matrix fails: the stranger's `HEAD` was forwarded.
- **Mutation: `HEAD` forwarded upstream as `GET`.** The served matrix fails ("forwarded as HEAD").
- **Mutation: `HEAD` of a suspended owner's card refused.** The served matrix fails.
- Each of these mutations is a `HEAD`-only regression that the old `GET`-only matrices passed by construction.

## Checks

Run with this crate's own target directory and `STRATUM_TEST_POD_SERVER` naming a built `solid-pod-rs-server`:

```
cargo fmt -p stratum-gate -- --check                                    exit 0
cargo clippy -p stratum-gate --all-targets --locked --no-deps -- -D warnings   exit 0
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps          exit 0, no warnings
cargo test -p stratum-gate --no-fail-fast
  unit (src/lib.rs)      31 passed; 0 failed
  bin (src/main.rs)       0 passed
  tests/gate             82 passed; 0 failed   (finished in ~10.2 s)
  tests/real_pod          3 passed; 0 failed
  doctests                3 passed; 0 failed
```

- **Totals:** 119 tests, up from 113. New: 1 unit, 4 integration, 1 doctest.
- **Stability:** `tests/gate` was run three more times, 82 passed each time.
- **Why clippy ran with `--no-deps`:** without it, clippy stops in `stratum-node-core` (`match` on a boolean, `profile.rs:625`). That crate is being edited by another engineer, and the error is not in this crate.

## Needs the lead

1. **R11:** contract sentence: "a read counts as forwarded once it has passed the re-test under the permit lock". Optionally, choose whether signed reads should get the post-answer check the profile now has.
2. **R14:** contract wording "503 `gate_unavailable` (decision `lease_expired`)" in E3a.3 and the gate decisions. Correct `e2e-build.md` line 58 and `gate-build.md` line 49. Or, if the code should go on the wire, make the five-part change listed under R14.
3. **R16:** E3a.3 and E3a.13 wording for `HEAD`: the refusal is identified by its status and the log decision, since a `HEAD` answer has no body.
