# Step 2 review fixes: `stratum-gate` (K02, K05, K06, K07, K18)

Date: 4 December 2026. Scope: `crates/stratum-gate` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-2-code-review.md](../../expectations/step-2-code-review.md) and the contract is [step-2.md](../../expectations/step-2.md).

## Outcome

- All five findings are **confirmed**. The crate was unchanged since 9137098 (`git diff 9137098 HEAD -- crates/stratum-gate` was empty), so each claim was checked against the cited lines as they stand.
- For each finding a test was written first and run against the unfixed code. All of them failed for the reason the finding gives. The code was then fixed and the same tests pass.
- There are no new dependencies, no `unsafe`, and the code stays on MSRV 1.89. Every item added has rustdoc. The crate-level decision list in `lib.rs` now follows the contract's numbering.

## Failing first: the run before any fix

There are 8 new tests at this stage, plus one control test (`slow_upload_still_fresh_is_forwarded`), which passes both before and after the fix. Output of `cargo test -p stratum-gate --no-fail-fast --test gate` and `--lib`, with only the test code changed:

```
test decisions::oversized_put_is_judged_on_authentication_first ... FAILED      unsigned: left 413, right 401
test decisions::pause_is_tested_before_the_before_start_rule ... FAILED         paused, decision 9: left 401, right 503
test decisions::slow_duplicate_is_refused_after_the_first_entry_was_purged ... FAILED   left 201, right 401
test directory::lease_is_tested_again_once_the_body_is_in ... FAILED            left 201, right 503
test limits::caller_that_never_reads_is_cut_off ... FAILED                      the gate never gave up on a caller that does not read
test result: FAILED. 49 passed; 5 failed
test replay::tests::stale_event_is_not_reinserted_after_purge ... FAILED
test upstream::tests::head_is_built_without_a_copy_of_the_body ... FAILED
test http::tests::write_to_a_peer_that_never_reads_times_out ... FAILED         (outer 5 s timeout elapsed: the write never ended)
test result: FAILED. 17 passed; 3 failed
```

The K05 integration test forwarded the duplicate (201). That reproduces the review's scenario end to end.

## Per finding

### K02: the lease is not tested again after the body is read. CONFIRMED

- **Claim:** `pod` tested `lease_current(now)` once, at decision 3. `take_permit()` took no time argument and tested only `pod_writes` (`directory.rs`, `take_permit`). A write that started inside the lease and finished its body after the lease ran out was forwarded.
- **Test:** `directory::lease_is_tested_again_once_the_body_is_in`.
  1. The controller is stopped, so the lease ends at T0+300.
  2. A PUT is signed at T0+299. Its head and all but 5 body bytes are sent.
  3. After a 250 ms pause, so the gate passes decisions 3 to 8 at the old time, the clock moves to T0+300 and the rest of the body is sent.
  4. Expected: 503 `gate_unavailable`, log decision `lease_expired`, nothing upstream. Before the fix the result was 201.
- **Unit test:** `directory::tests::permit_tests_the_lease_at_the_time_it_is_taken` covers no directory, inside the lease, lease over, and lease-over taking precedence over a pause.
- **Fix:**
  - `State::take_permit(now)` tests the lease first, under the same lock as the pause, low-space test and permit count. It returns the new `WriteRefusal::LeaseExpired`.
  - The handler reads the clock again once the body is in. Writes call `take_permit(now)`. Reads (no body) test `lease_current(now)` at the same point.
  - Both refusals use `Refusal::lease_expired()`, which decision 3 also uses, so the status, code, message and log decision are the same.

### K05: the replay reservation uses the clock from the start of the request. CONFIRMED

- **Claim:** `reserve(id, created_at, now)` got the `now` read when the head arrived. It purged by that value, so a slow request could put back an ID that another request had purged.
- **Tests:**
  - `decisions::slow_duplicate_is_refused_after_the_first_entry_was_purged`:
    1. An event created at T0 is forwarded.
    2. Its second presentation sends its head at T0.
    3. At T0+61, B's unrelated signed GET reaches the cache and purges the first entry.
    4. The second presentation then finishes its body. Expected: 401 with `WWW-Authenticate: Nostr`, and only 2 requests upstream. Before the fix: 201, forwarded.
  - `replay::tests::stale_event_is_not_reinserted_after_purge` is the unit form of the same sequence (1000 / 1061 / 1062).
  - `replay::tests::an_earlier_clock_reading_cannot_reinsert_a_purged_entry`: a request whose clock read 1060, arriving after another request purged at 1061, is still refused. This is the second-boundary race the advisor raised. It would break E2.13's racing-duplicate clause.
  - `replay::tests::a_clock_glitch_does_not_poison_the_cache`: after a reservation at 5000 (a clock that jumped ahead), an event created at 990 is still accepted at 1000. This was written failing-first against the first version of the high-water mark, which was unclamped and returned `Stale`. Unclamped, a single forward clock step would have refused every signed pod request until real time caught up.
  - `replay::tests::retention_is_the_signing_window` pins `REPLAY_RETENTION_SECS` to `RequestPolicy::DEFAULT_MAX_CLOCK_SKEW` (60 s), the window the gate verifies with.
  - Control: `decisions::slow_upload_still_fresh_is_forwarded`. A body that takes until `created_at + 60` is still forwarded.
- **Fix:**
  - Decision 10 reads the clock immediately before the reservation. The before-start rule, the purge and the new stale test all use that value.
  - `ReplayCache::reserve` refuses `ReserveError::Stale` when `created_at + 60 < now`, before inserting anything. The handler maps it to 401, log decision `stale`.
  - The cache also keeps the time of its last reservation and uses `max(now, min(latest, now + 1))`. Its time is therefore never more than one second behind the caller's reading, which closes the race at a second boundary. A clock that jumped ahead and came back is forgotten after one reservation. Trade-off: a clock glitch can still weaken the purge for a moment, and the pod server's own replay check is the backstop.
  - The integration test also asserts the log decision is `stale`. If the clock had moved before the head was judged, the refusal would have been `bad_signature`. The K02 test likewise asserts that the refusal's `bytes_in` includes the 10 body bytes, which tells the re-test after the body read apart from decision 3. Both share `lease_expired`.
- Two existing unit assertions expected a stale event to be reserved again ("gone after +60"; "room after expiry", which reused an event created at 100 at time 161). That is the behaviour K05 forbids. They now expect `Stale`, and use a fresh event for the room-after-expiry case.
- **Consequence to note:** an upload whose body takes more than 60 s after its event's `created_at` is now refused at the gate (401). The pod server would refuse it anyway, because it checks the same ±60 s window when the request reaches it.

### K06: writes to the caller have no deadline. CONFIRMED

- **Claim:** `Conn::write_all` was a bare `stream.write_all`. `relay` applied `stall` only to upstream reads, and `finish` (the gate's own responses) had no bound either.
- **Tests:**
  - `limits::caller_that_never_reads_is_cut_off`:
    1. The upstream answers with a 16 MiB body. The client sets a 4 KiB receive buffer and never reads. The body stall timeout is 300 ms.
    2. Expected: the request's log line appears, which is written only after `relay` returns and just before the connection task ends and its slot is freed.
    3. Then the client drains the socket and has received less than 16 MiB. Before the fix no log line appeared within 5 s.
  - `http::tests::write_to_a_peer_that_never_reads_times_out`: an in-memory duplex that is never read returns `TimedOut`. Before the fix it hung until the outer 5 s guard expired.
  - `http::tests::write_to_a_slow_reader_that_keeps_reading_completes` shows the deadline measures stalls, not total time.
- **Fix:**
  - `Conn::write_all` is replaced by `Conn::write_all_within(data, stall)`, which loops over `write` with each call under `timeout(stall)`. It returns `TimedOut` on a stall and `WriteZero` on a zero-length write.
  - The bare method is removed, so the compiler sends every connection write through a deadline:
    - `finish` (every gate-produced response) passes `timeouts.body`;
    - `relay` takes a new `caller_stall` argument, which `respond` sets to `timeouts.body`, and expiry is `RelayError::Caller`. The connection then closes and the slot is freed;
    - upstream writes in `exchange` pass the upstream timeout, inside its existing overall deadline.
- The gate's own refusals are a few hundred bytes. They block only if earlier keep-alive responses already filled the socket buffers, so their integration coverage is through the shared path. The duplex unit test covers the primitive, and removing the bare method is what proves no unbounded write remains.

### K07: two copies of an upload. CONFIRMED

- **Claim:** `Outgoing::encode` built a new `Vec` of head plus body while `request.body` stayed alive, so each in-flight upload held two copies against a budget that counts one.
- **Test:** `upstream::tests::head_is_built_without_a_copy_of_the_body`. With a 1 MiB body, the encoded head's capacity must be under 4 KiB and must end at the blank line. Before the fix it held the whole body.
- **Fix:** `encode_head` builds only the request line and header section. `exchange` writes the head, then `&request.body`, as two writes under the same deadline. The byte-exact `forwarding::*` tests still pass, so the upstream sees the same bytes.
- **A second over-count, found while checking K07 (not in the review), also fixed:**
  - The body was read by `read_body`, whose buffer grows by doubling in 16 KiB reads. A body of length *n* could sit in up to about 2*n* of capacity, and briefly in two buffers during a reallocation.
  - Pod bodies now use `Conn::read_body_exact`. It makes one `try_reserve_exact(n)` and reads only the bytes still missing, so it never reads past the body.
  - Unit test: `http::tests::exact_body_read_allocates_once_and_stops_at_the_length` (capacity equals the length, and pipelined bytes are left for the next read).
  - Generic `read_body` is unchanged, because it also reads upstream chunk sizes, where reserving the declared length up front would be unsafe.

### K18: decision order. CONFIRMED

- **Claim:** the 413 check ran before decision 5 (`Authorization`), and the before-start rule ran before the budget, body read and pause test.
- **Tests:**
  - `decisions::oversized_put_is_judged_on_authentication_first`. Only the head is sent, with `Content-Length: 1000000`. An unsigned PUT gets 401 with `WWW-Authenticate: Nostr`, and a non-member's signed PUT gets 403. Nothing goes upstream. Before the fix the unsigned PUT got 413.
  - `decisions::pause_is_tested_before_the_before_start_rule`. With writes paused, a write signed at T0−5 (fresh, and dated before the gate's start at T0) gets 503 with `Retry-After: 10`. After writes resume, the same bytes get 401 (before start). Before the fix the paused case got 401.
- **Fix:** `pod()` now runs in the contract's order:
  1. Decisions 3 to 8, all against the clock read when the head arrived.
  2. Decision 9:
     - both 413 tests (`max_pod_body_bytes`, and the whole budget), still on `Content-Length` alone, so nothing is read;
     - the budget reservation (503);
     - the body read (408);
     - the clock read again, then the lease test (503), then pause or low space (503 or 507) and the write permit, under one lock.
  3. Decision 10, with the clock read again immediately before it: before start (401), stale (401), duplicate (401), cache full (503).
  4. Upstream.
- The existing 413, budget and before-start tests pass unchanged, because each signs as an active owner.
- **Before-start rule versus pause:** the contract is explicit (before-start is decision 10, the pause is decision 9), so I followed it. It is also the safer order. An event dated before the gate's start can never succeed at this gate during the start window, and after it the event is stale, so refusing it later rejects nothing that a retry could have succeeded with. Answering the pause first spends nothing, which step 9's "can be resent unchanged" promise needs.

## Contract wording for the lead to record

1. **Decision 9:** the `max_pod_body_bytes` 413 sits beside the whole-budget 413, after decision 8 and before the body is read. So an unauthenticated or non-member request with an oversized `Content-Length` gets 401 or 403, not 413.
2. **Decision 9, once the body is in:** the gate reads the clock again and re-tests the lease, giving the same 503 as decision 3. For a write this happens under the same lock as the pause and low-space tests and the permit. For a read it happens at the same point.
3. **Decision 10:** the gate reads the clock again immediately before the reservation. The before-start rule, the purge and freshness all use that reading. An event now more than 60 s past its `created_at` is refused with 401 as stale. The cache's time is the caller's reading raised to the time of the last reservation, by at most one second.
4. **E2.15 / gate decisions:** each write to a caller, whether the gate's own response or a relayed one, has a stall deadline equal to the body stall timeout (10 s). Expiry closes the connection and frees its slot.
5. **Gate decision 9 (budget):** an in-flight pod body is held once, in one allocation of its length. The upstream request is sent as head, then body.

## Discrepancy noted, not changed

[gate-build.md](gate-build.md), "Decisions the contract did not settle", item 2, says that "a non-binding check of `pod_writes` runs before the body is read". The code at 9137098 has no such check. The contract tests the pause after the body (decision 9), so I did not add one. The build report's sentence is stale.

## Gates (after the fix)

Run with `CARGO_TARGET_DIR=<target dir>`:

```
$ cargo fmt -p stratum-gate -- --check                                  (no output; exit 0)
$ cargo clippy -p stratum-gate --all-targets --locked -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.91s
$ STRATUM_TEST_POD_SERVER=<pod server binary> \
  cargo test -p stratum-gate --no-fail-fast
     Running unittests src/lib.rs         test result: ok. 26 passed; 0 failed
     Running unittests src/main.rs        test result: ok. 0 passed; 0 failed
     Running tests/gate/main.rs           test result: ok. 54 passed; 0 failed
     Running tests/real_pod.rs            test result: ok. 2 passed; 0 failed
   Doc-tests stratum_gate                 test result: ok. 2 passed; 0 failed
$ RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps
   Generated <target dir>/doc/stratum_gate/index.html
```

After the final change, the `gate` target was run three more times in a row, and every run gave 54 passed. The split-body tests depend on a 250 ms pause and did not flake.

Not run, as the brief requires: workspace-wide commands and the `stratum-e2e` suite.
