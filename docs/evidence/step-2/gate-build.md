# Step 2: `stratum-gate` build report

Date: 4 December 2026. Scope: `crates/stratum-gate` only (new, `publish = false`). Nothing is committed; every file is in the working tree. No other crate was edited.

## Outcome

- The library, the `stratum-gate` binary and every test target in this report are written, and the four gates pass (output under [Gate output](#gate-output)).
- **Dependencies:** no line was added to the root `[workspace.dependencies]`. The member manifest uses `anyhow`, `clap`, `getrandom`, `hex`, `serde`, `serde_json`, `stratum-node-core`, `thiserror`, `tokio`, `tracing` and `tracing-subscriber`, all existing workspace dependencies. It turns on tokio's `io-util` feature in the member manifest (`tokio = { workspace = true, features = ["io-util"] }`). That is a feature of an existing dependency, not a new one. Dev-dependencies: `axum`, `base64` and `tempfile`, all existing.
- **Not used, as the brief requires:** `stratum-store`, `stratum-signer` and `stratum-node-config`. The directory supplies the limits as plain integers.
- **Code rules:** no `unsafe`, and no `unwrap` outside tests. The workspace lint table applies, with three exceptions, each an `#[expect(clippy::too_many_lines)]` with a reason: one in the library (the function that keeps the eleven decisions in order) and two in tests (the E2.10 table, `grammar::cases`, and the E2.9 matrix, `real_pod::e2_9_isolation_matrix_through_the_gate`).
- **Tests:** 56 in all. 15 unit, 37 against stand-ins, 2 against the real pod server, 2 doctests.

## Module map

| File | Lines | What it holds |
|---|---|---|
| `src/lib.rs` | 450 | Crate docs (the decision list), `GateOptions`, `start`, `GateHandle`, `StartError`, the constants, and the bounded accept loop (a 256-permit semaphore, as the controller's `Limited` does, without axum) |
| `src/http.rs` | 873 | The strict HTTP/1.1 reader and writer. `parse_request_head` implements the grammar. `Conn` does head reads under a deadline, body reads under a stall timeout, chunked decoding and the lingering close. Response-head parsing, framing rules, and the list of response fields to drop |
| `src/handler.rs` | 634 | One connection: decisions 1 to 11 in order, building the upstream request, the spawned upstream exchange that owns the write permit, the admission path, the error shape |
| `src/directory.rs` | 458 | `Directory` (parses and validates the answer), `State` (directory, lease, permit count and last unanswered write, all under one mutex), `WritePermit` (released on drop), `Report` (`drained` and `tainted`) |
| `src/poller.rs` | 131 | The directory client: long poll on `gate.sock`, re-sent at once when the report changes, reconnection with doubling backoff |
| `src/upstream.rs` | 301 | `Outgoing` (built from the parsed parts), `exchange` (one attempt, TCP or Unix socket, one deadline), `relay` (re-framed response), `read_whole` (the directory answer) |
| `src/replay.rs` | 129 | Bounded replay cache with expiry and atomic reserve |
| `src/ratelimit.rs` | 63 | Fixed 60 s window for `redeem` on the injected clock |
| `src/log.rs` | 124 | The `Entry` type, which has no field that could carry a secret, and the line writer |
| `src/clock.rs` | 71 | `Clock`, `SystemClock`, `ManualClock`, as in the controller |
| `src/main.rs` | 81 | Flags (`--listen`, `--bind-private-network`, `--upstream`, `--run-dir`), signal handling. The request log goes to stdout; tracing goes to stderr |

Test layout:

- `tests/gate/` is one test binary with modules `grammar`, `decisions`, `forwarding`, `directory`, `limits`, `admission` and `log`. They share a `common` module holding the recording upstream (raw TCP, which records each head byte for byte and can answer, hold or close), the stand-in controller (axum on `UnixListener` for `gate.sock` and `tenant.sock`, with the contract's long-poll rule driven by a `watch` channel), a raw-bytes client and a log capture. Putting them in one binary means every helper is used, so `-D warnings` holds without `allow(dead_code)`.
- `tests/real_pod.rs` is the named real-server target.

`ORIGIN` in the tests is `https://stratum.test`.

## Expectations and the tests that cover them

| ID | What is checked | Test (file::name) |
|---|---|---|
| E2.9 | A and B write and read back their own bytes. Each is refused (403, from the pod server) on the other's pod for GET, HEAD, PUT, DELETE, container listing (root and nested) and root ACL read. A's bytes are intact afterwards. A grants B Read by appending an authorisation to `/pods/<A>.acl`: B can read, still cannot write (403). A withdraws the grant by restoring the original: B is refused again. C is refused with 403 on A's pod, B's pod and its own, for GET and PUT. Unsigned requests get 401 `WWW-Authenticate: Nostr`. | `real_pod::e2_9_isolation_matrix_through_the_gate` |
| E2.10 | 69 raw-byte cases, each checked for status, code and a JSON body; the recording upstream records **none** of them.<br>- **404:** every listed path, plus `/`, `/pods/`, an uppercase or short key, `/pods/<pk>`, `/pods/<pk>.acl/y`, `/pods/<pk>.acl/`, `/internal/v1/directory`, and a signed POST to the admin route carrying the admin key.<br>- **400, path shape:** `%20`, space, `;`, `\`, `.`, `..`, `//`, `#`, non-ASCII.<br>- **400, grammar:** 30 cases. Absolute, `*` and authority forms; HTTP/1.0 and HTTP/2; duplicate Host, Authorization, Content-Length, Content-Type and Origin; Transfer-Encoding with and without Content-Length; Connection naming a field or Upgrade; Upgrade; Expect; PUT without Content-Length; a negative length; GET with a body; a missing Host; folding; a space before the colon; bare LF; bare CR; a NUL in a value; bad query characters; a leading blank line; a double space; a head over 16 KiB.<br>- **421:** a wrong Host, or another port.<br>- **403:** a wrong Origin, or an `http://` Origin.<br>- **405:** POST, PATCH, OPTIONS, PROPFIND, lowercase `get`, TRACE, and DELETE of the root ACL. | `grammar::refusals_never_reach_the_pod_server`, `grammar::method_refusal_names_the_allowed_methods`, `grammar::host_is_case_insensitive_and_origin_may_be_absent`; unit `http::tests::grammar_refusals` |
| E2.11 | Through the gate, for a plain resource, a name ending in a dot, a name containing `~` and a nested child, a unique marker is written and the file holding it is found on disk under `JSS_ROOT/pods/<A>/` and nowhere else; each reads back the same bytes.<br>- The container listing is parsed as JSON-LD. Every `@id` outside `@context` must be root-relative or on the canonical origin, and must lie under `/pods/<A>/`.<br>- A marker written to the root ACL lands in `JSS_ROOT/pods/<A>.acl` and only there.<br>- A nested ACL, at the path `PodPath::acl_path` gives for the container, lands inside A's pod.<br>- DELETE removes exactly the resource addressed. | `real_pod::e2_11_forwarded_paths_mean_the_same_to_the_pod_server` |
| E2.12 | The upstream head is asserted **byte for byte**: method, path and query; `Host` set by the gate; `Authorization`; `Content-Type`; `Content-Length` re-rendered from the parsed number (`0011` becomes `11`); both `Accept` lines; `If-Match`, `If-None-Match`, `Range`; `Connection: close`. `x-pod-admin-key`, `x-invite-token`, `Cookie`, `Forwarded`, `X-Forwarded-*`, `User-Agent` and `Keep-Alive` are absent.<br>The response loses Set-Cookie (both), every Access-Control-*, Keep-Alive, Proxy-*, and trailers, and keeps Content-Type, ETag, Link and WWW-Authenticate; chunked and close-delimited bodies are re-framed; HEAD keeps the length with no body; keep-alive serves two requests on one connection.<br>The upstream is never retried (one attempt, 502).<br>On the real server, a signed POST to `/_admin/provision/<D>` carrying the correct admin key gets 404 and creates no pod directory; a normal write carrying the header succeeds and provisions nothing. | `forwarding::*` (5 tests), `real_pod::e2_9…` (admin-key step) |
| E2.13 | A replayed event gets 401, and is still refused at `created_at + 60` and after it. Sixteen concurrent duplicates: exactly one forwarded and 15 refused with 401. Saturation: capacity 2 gives 503 `gate_unavailable`, the live entry is still refused (not evicted), and there is room again after expiry. Simulated restart: a gate started at T+100 refuses an event dated T+95 (401), accepts one dated T+100, and at T+159 still refuses one dated T+99. Only requests that passed membership are recorded: C's request is refused at decision 6, C is admitted, and the identical request is then forwarded. | `decisions::replayed_event_is_401`, `concurrent_duplicates_forward_exactly_once`, `full_cache_refuses_and_keeps_live_entries`, `events_from_before_start_are_refused_for_sixty_seconds`, `refused_requests_are_not_recorded`; unit `replay::tests::*` |
| E2.14 | Membership added and removed without a restart. Controller stopped: pod traffic continues at +299 s and admission answers 503; at +300 s pod routes answer 503. The controller returns with a new epoch, revision 1 (the gate held 50) and without B: the lease is renewed, B is refused, and the next request names the new epoch with `after=1`. With no directory, pod and admission routes answer 503 while decision 1 still answers 404. | `directory::membership_change_reaches_the_gate_without_restart`, `controller_away_lease_and_new_epoch`, `no_directory_is_503_on_pod_and_admission_routes`; unit `directory::tests::new_epoch_replaces_whatever_the_revision`, `lease_runs_out` |
| E2.15 | Over the `redeem` limit gives 429 with `Retry-After: 45`; `notice` is not limited; the next window passes. A pod body over the limit gets 413 **with no body sent at all** (proof it was decided from Content-Length), and exactly at the limit gets 201. An admission body over 64 KiB gets 413; exactly 64 KiB passes. A slow head, a stalled body and an idle connection are each closed with no response. With 256 connections held, the 257th is not served; it is served once one closes. | `limits::*` (5 tests) |
| E2.16 | Six requests (forwarded, refused at membership, outside the allow-list, bad path shape, grammar, wrong Host) give six JSON lines with all nine fields and the expected decision, status and route class. No line contains the Authorization token, `Nostr`, the query string or the body. Owner and requester keys, method, time from the clock and byte counts are checked. An unverified author is not logged as requester. The real-server matrix's log is also searched: one line per request, with no `Nostr`, no body and no path beyond the owner key. | `log::log_lines_hold_the_fields_and_nothing_secret`, `real_pod::e2_9…` (log step); unit `log::tests::writes_one_json_line` |
| E2.20 | With `low_space`, PUT and DELETE get 507 `insufficient_storage` and GET is forwarded; when space returns, writes pass. | `directory::low_space_refuses_writes_and_keeps_reads` |
| E2.22 (gate half) | A pause gets 503 with `Retry-After: 10` on writes, reads continue, and `drained=true` is reported with `after` at the pause revision. Forty writes race a pause: once the controller sees `drained=true`, no further write reaches upstream; every write is either forwarded and answered, or refused with 503. | `directory::pause_refuses_writes_with_retry_after_and_reports_drained`, `writes_racing_the_pause_never_follow_drained` |
| E2.23 (gate half) | A write is held at the upstream and its caller disconnects. The pause arrives; for 400 ms `drained` stays false. The upstream then answers, the gate reports `drained=true` within 2 s (the parked poll is dropped and re-sent; it does not wait out the 30 s wait), and upstream records the request as answered.<br>`tainted=true` from start; `tainted=false` once 60 s have passed.<br>A write whose upstream closes without answering gets 502, with one attempt, and taints for exactly 60 s; a read that fails the same way does not taint.<br>An upstream timeout on a write gets 504 and taints.<br>The boot identifier is 32 hex digits and is sent as `gate`. | `directory::permit_is_held_until_upstream_answers_even_if_the_caller_leaves`, `directory_request_carries_the_reported_values`, `unanswered_write_taints_for_sixty_seconds`, `upstream_timeout_on_a_write_is_504_and_taints`; unit `directory::tests::permits_drained_and_taint` |
| Admission routes | `tenant.sock` receives exactly `authorization`, `content-type`, `content-length`, `host` (the gate's) and `connection` (axum shows the gate's `Connection: close`), with the target and body as sent. Set-Cookie and CORS are removed from the answer. 405 for other methods, 404 for a nested name, 421 for a wrong Host. 503 when the controller is away. | `admission::*` (2 tests), `directory::controller_away_lease_and_new_epoch` |

The `real_pod` target fails without `STRATUM_TEST_POD_SERVER`. I checked this: with the variable unset, both tests panic with "STRATUM_TEST_POD_SERVER must name the solid-pod-rs-server binary; the real_pod target fails rather than skips without it". The server is started with `env_clear()` and exactly the eight variables, and the target waits for the **exact** port (C30).

## Decisions the contract did not settle

1. **Hand-rolled HTTP/1.1.** I used no HTTP library on either side. hyper normalises duplicate fields, folding and framing, which are exactly what E2.10 must refuse, and the gate never relays bytes. The result is about 870 lines in `http.rs`, with unit tests.
2. **The body is read after decision 9 and before decision 10**, so a permit is taken only once the whole body is in memory. A member cannot hold a permit open by trickling a body, so no backup is blocked that way. A non-binding check of `pod_writes` runs before the body is read, so a paused or full gate does not take an upload only to refuse it. The binding test-and-take still happens under one lock.
3. **Worst-case memory is 256 × `max_pod_body_bytes`.** At the 16 MiB default that is 4 GiB; at the schema's 1 GiB maximum it is 256 GiB. Nothing bounds the total. See the contract problems below.
4. **The permit is released when the pod server's response head arrives** (or the exchange fails). The response body is then relayed without the permit. The upstream exchange runs in its own spawned task, which owns the request and the permit, so nothing the caller does can cancel it.
5. **Taint.** A forwarded write taints on every exchange failure: connection refused, I/O error, malformed response, timeout. Reads never taint.
6. **Re-sending.** The directory client re-sends at once when `tainted` changes as well as `drained`. Otherwise the end of the 60 s start window would reach a waiting backup only after the parked 30 s poll. A 250 ms tick re-reads the report, so time-driven changes (taint expiry under the injected clock) are noticed too.
7. **Directory application.** A different epoch replaces the directory. Within one epoch, a revision equal to or newer than the held one replaces it and renews the lease; an older revision is ignored and renews nothing. The lease is `min(lease_secs, 300)` from the time the answer arrived.
8. **Validating a directory answer.**
   - The epoch must be 1 to 128 lowercase hex digits.
   - The origin must be `http(s)://authority`, with no path.
   - Each `pk` must be lowercase hex of a valid key, and must not repeat.
   - Each state must be `provisioned` or `active`.
   - Unknown fields are tolerated.
   - A refused answer keeps the held directory and counts as a failed poll (backoff, no lease renewal).
9. **`Host` comparison** is ASCII case-insensitive against the authority exactly. `stratum.test:443` is refused, because the default port is not treated as the same authority. `Origin`, when present, must equal the canonical origin byte for byte.
10. **Upstream `Host`** is the canonical authority, towards the pod server and towards `tenant.sock` alike, so what the controller sees matches what was signed. **The controller's tenant socket must accept that Host.** Step 1's loopback-Host rule must not be applied to `tenant.sock`.
11. **Grammar additions.**
    - GET, HEAD and DELETE with a non-zero `Content-Length` get 400.
    - Request-line bytes outside visible ASCII get 400.
    - A field value holding a control byte or a non-ASCII byte gets 400.
    - HTTP/1.0 gets 400, as the contract says, rather than 505.
    - A head over 16 KiB gets 400 rather than 431.
12. **Admission routes.**
    - The name after `/api/v1/admission/` must be one segment of `[a-z0-9-]`; anything else is 404.
    - Methods are GET, HEAD and POST; anything else is 405 with `Allow`.
    - The query is forwarded if it passes the pod query rule.
    - The rate limit counts `redeem` requests that pass the Host and Origin checks, gate-wide, in a fixed 60 s window on the injected clock.
13. **Bounds.**
    - The head deadline is 10 s, from accept or from the end of the previous response.
    - A body read stalls out after 10 s without progress.
    - The upstream deadline is 60 s for connect, send and response head, and per read while relaying.
    - The directory poll timeout is wait + 15 s.
    - Reconnection backoff starts at 100 ms, doubles, and is capped at 5 s.
    - The replay cache holds 65,536 entries.
    - Tests shorten some of these through `GateOptions`; the binary uses the defaults.
14. **Lingering close.** After a refusal, the gate shuts its write side and discards input for up to 500 ms or 1 MiB. Closing with unread input makes the kernel send a reset, which can destroy a 400 or 413 the caller has not read yet. The 16 KiB-head and 413-before-body tests depend on this.
15. **Request log.**
    - `requester` is the verified signer only, `null` until decision 7 passes.
    - `owner` is the key in the path once decision 1 passes.
    - `route` is one of `unparsed`, `pod`, `admission`, `other`.
    - A stalled body is logged with `status: null` and decision `body_stalled`.
    - A head that never completes is not a request and is not logged.
    - A failed log write is dropped; the gate keeps answering.
16. **Error codes for the gate's own refusals.**

    | Status | Code |
    |---|---|
    | 400 | `bad_request` |
    | 401 | `unauthorized`, always with `WWW-Authenticate: Nostr`, not only at decision 5 |
    | 403 | `forbidden` (Origin, non-member) |
    | 404 | `not_found` |
    | 405 | `method_not_allowed`, with `Allow` |
    | 413 | `payload_too_large` |
    | 421 | `misdirected_request` |
    | 429 | `too_many_requests` |
    | 503 | `gate_unavailable`, for no directory, lease run out, writes paused, replay cache full and controller away |
    | 507 | `insufficient_storage` |

    Every gate-produced response closes the connection.

## Contract problems

1. **Without a directory the canonical origin is unknown, so decision 2 cannot precede decision 3.** The origin reaches the gate only in the directory, and the flags the brief names carry none. A gate that has never received a directory therefore answers 503 where decision 2 would answer 421 or 403. Decision 1 still works first (400 and 404 do not need the origin). The same holds for admission routes: they answer 503 until the first directory arrives, even when `tenant.sock` is up. If the lead wants 421 and 403 before any directory, the gate needs a `--canonical-origin` flag. It cannot read the control directory's `canonical-origin` file: that directory also holds `admin-key`, and E2.18 gives the gate no mount containing the key. So without changing the volume layout, the flag is the only route. With an expired lease the last known origin is used, so decision 2 still precedes decision 3.
2. **The contract names no code for an upstream failure.** I used 502 `bad_gateway` (connection refused, I/O error, malformed response) and 504 `gateway_timeout`. A controller that is away on an admission route is 503 `gate_unavailable`, as E2.14 states. If the lead prefers 503 `gate_unavailable` for the pod server as well, it is a two-line change in `Refusal::upstream`.
3. **The body memory bound is the product of two limits.** `max_pod_body_bytes` goes up to 1 GiB in the schema and 256 connections may each buffer one body. Either cap the field lower, or add a gate-wide body budget (say 256 MiB, with 503 beyond it). The latter needs a contract line, because 503 for that cause is not stated.
4. **An event is spent at decision 9 even when decision 10 refuses it.** A write refused with 503 while paused, or 507 for low space, or one whose body stalls, has already been reserved. The client must sign again; the gate refuses an identical resend as a replay. This follows from the order the contract gives. **E2.27's client (`stratum pod put` and `join`) should treat 503 and 507 as "re-sign and retry", never "resend".**
5. **Identical requests in the same second are one event.** A NIP-98 event ID covers author, `created_at` (seconds), URL, method and payload digest, not the signature. So the same GET signed twice within one second is the same event, and the gate (like the pod server) refuses the second with 401. The stand-in and real-server tests had to move the clock on before repeating a request. The E2.27 client must do the same for any repeat (for example `join`'s probe write and read-back when they hit the same URL in one second).

## Cross-check against the controller in the tree

I read the controller's in-tree `src/api/gate.rs`, `src/api/tenant.rs` and `src/directory.rs` and edited none of them. No mismatch with the gate:

- **The directory query.** The controller requires `gate` as 32 lowercase hex digits, `epoch` and `after` together (epoch as 32 hex digits, after a decimal number), `drained` and `tainted` as `true` or `false`, and `wait`, and refuses unknown or repeated parameters. The gate sends exactly these.
- **The answer.** `pk` is bare lowercase hex. `state` uses `MemberState`'s lowercase serde form. The epoch is 32 hex digits, inside the gate's 1 to 128. `lease_secs` and `canonical_origin` are present. `pod_writes` is one of `open`, `paused`, `low_space`. `limits` holds both fields, with `max_pod_body_bytes` as a `u32`. The gate accepts all of this.
- **`tenant.sock`.** It has no `Host` check: it verifies signed URLs against `<canonical origin><path>` whatever `Host` says. It requires `application/json` on bodies, which the gate passes through as sent.
- **One note, not a gate defect.** The controller verifies tenant signatures over the path without the query, while the gate forwards the query as received. A client that signs an admission URL carrying a query is therefore refused by the controller. The contract signs tenant routes over `<canonical origin><path>`, so this matches the contract.

## Gate output

All four were run with `export CARGO_TARGET_DIR=/home/devuser/workspace/.tmp/target-gate`, from `/home/devuser/workspace/stratum`.

`cargo fmt -p stratum-gate -- --check` (exit 0, no output):

```
(no output)
```

`cargo clippy -p stratum-gate --all-targets -- -D warnings` (exit 0):

```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.11s
```

`STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server cargo test -p stratum-gate` (exit 0):

```
     Running unittests src/lib.rs
test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running unittests src/main.rs
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/gate/main.rs
test result: ok. 37 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.07s
     Running tests/real_pod.rs
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.07s
   Doc-tests stratum_gate
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.25s
```

The stand-in suite was also run five times in a row: 37 passed each time.

`RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps` (exit 0):

```
 Documenting stratum-gate v0.1.0-alpha.1 (/home/devuser/workspace/stratum/crates/stratum-gate)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.40s
   Generated /home/devuser/workspace/.tmp/target-gate/doc/stratum_gate/index.html
```

## Follow-up

This section changes three earlier parts of the report:
- decision 2 above (body read before the permit);
- contract problem 3 (body memory), now closed;
- contract problem 4 (a refused write uses up its event), now closed.

Problem 2 (502/504) and problem 1 (503 before the first directory) are unchanged, as the lead asked. Both are going into the contract.

### What changed

- **Body budget.** There is a new flag, `--body-budget-bytes`, defaulting to 536870912 (`DEFAULT_BODY_BUDGET_BYTES`, 512 MiB). The library equivalent is `GateOptions::with_body_budget_bytes`; the code is in `src/budget.rs`. A reservation is a `Mutex<u64>` count with a guard that gives the bytes back on drop. I did not use `tokio::Semaphore` because it counts in `u32`.
  - **Too large.** A `Content-Length` larger than the whole budget is refused with 413 `payload_too_large`, even when `max_pod_body_bytes` allows it. The check is the size check at decision 4, before anything is read.
  - **Doesn't fit now.** If the reservation doesn't fit beside what is already held, the answer is 503 `gate_unavailable` with `Retry-After: 1`, logged as decision `body_budget`. Nothing is read and no event is used up.
  - **Release.** The reservation travels with the upstream exchange task. The task drops the request (and with it the body) first, then the reservation, then the permit, so the count never falls below the memory actually held.
- **Reads are budgeted too.** This widens "a pod write" in the brief on purpose. A GET with a body was also read whole into memory, so budgeting only writes would have left the 256 × `max_pod_body_bytes` worst case open. A request without a body reserves 0, which always fits. Admission bodies stay outside the budget, since they are already bounded at 64 KiB each (16 MiB across 256 connections).
- **New order.** For a pod request, after decision 8 and the before-start check (which has no side effects), the order is:
  1. for a write, the permit check and take under the one lock (paused gives 503, low space gives 507);
  2. the body budget reservation;
  3. the replay reservation: an event already used gives 401, a full cache gives 503;
  4. the body is read;
  5. the request is sent once.

  If a step refuses, the steps before it are released because their guards are dropped. So a write refused with 503 or 507, or for the budget, has not used up its event, and resending the same bytes unchanged succeeds. Only requests that pass the membership check are still recorded, since decisions 5 to 8 come before all of this.
- **`peek_write` is deleted.** It was the non-binding check that ran before the body was read; the order above makes it unnecessary. The crate `//!` decision list, the handler comments and the `WritePermit` docs now describe the new order.

### A problem the new order creates (needs a contract line)

A write now holds its permit while its body uploads, so `drained` also waits for uploads in progress.
- Today the body timeout only limits each **stall**, at 10 s without progress. There is no limit on the total upload time.
- An active member who trickles a body one byte every 9 s can therefore hold a permit for a long time, and a backup waiting for `drained` waits with it.
- The previous order existed to prevent exactly this: the body was read before the permit was taken.
- The fix needs a number from the contract: either a whole-body deadline for a write (for example, a minimum rate), or reading the body before taking the permit while still reserving the event last. I have not invented that number.

### Tests added

**`tests/gate/budget.rs`:**
- larger than the whole budget gives 413 from the head alone, even under the pod limit, and a body of exactly the budget gives 201;
- doesn't fit now gives 503 with `Retry-After: 1`, answered from the head alone and not forwarded; once the holder finishes, the **same bytes** give 201;
- the budget is returned after success (three 600-byte writes in a row within a budget of 1000);
- the budget is returned after upstream failure (502, then 201);
- the budget is returned after the caller leaves during the exchange (held while the exchange runs, returned when it ends);
- the budget is returned after the caller leaves mid-body (held during the upload, returned, nothing forwarded);
- a replay 401 returns both the budget and the permit (a pause then reports `drained`).

**`tests/gate/directory.rs`:**
- a paused write is answered 503; after writes reopen, the identical bytes give 201;
- a low-space write is answered 507; after space returns, the identical bytes give 201.

**`src/budget.rs` unit tests:**
- reserve and return;
- no overflow at `u64::MAX`.

The resend tests do not use `eventually`, because it advances the clock and signs again. They wait for the controller query that reports the reopened revision as applied, then send the original bytes.

### Gate output after the follow-up

All four were run with `CARGO_TARGET_DIR=/home/devuser/workspace/.tmp/target-gate`.

- `cargo fmt -p stratum-gate -- --check`: exit 0.
- `cargo clippy -p stratum-gate --all-targets -- -D warnings`: `Finished \`dev\` profile [unoptimized + debuginfo] target(s) in 1.62s`, exit 0.
- `STRATUM_TEST_POD_SERVER=/home/devuser/workspace/solid-pod-rs/target/debug/solid-pod-rs-server cargo test -p stratum-gate`: exit 0.
  - unit: `ok. 17 passed`;
  - main: `ok. 0 passed`;
  - gate: `ok. 46 passed`;
  - real_pod: `ok. 2 passed`;
  - doctests: `ok. 2 passed`.

  The gate suite was then run five more times, `ok. 46 passed` each time.
- `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps`: `Finished`, generated `…/doc/stratum_gate/index.html`, exit 0.

No root `Cargo.toml` lines were added, and no new dependencies.

### Second follow-up: read the body before the permit

This settles the slow-upload problem above with the lead's decision. It replaces the "New order" bullet in the first follow-up and closes "A problem the new order creates".

**The order** for a pod request, after decisions 5 to 8 and the before-start check:
1. **Budget.** Reserve the body budget: 413 if larger than the whole budget, 503 with `Retry-After: 1` if it doesn't fit now.
2. **Body.** Read the whole body under the 10 s stall timeout and the new 300 s whole-body deadline. The deadline is `REQUEST_BODY_DEADLINE`, settable with `GateOptions::with_body_deadline` (for tests; there is no binary flag).
   - Either limit running out answers 408 `request_timeout`, logged as `body_timeout`.
   - A body cut short (end of stream) still closes the connection with no answer, because no one is left to read one.
3. **Permit.** For a write, under the one lock: 503 if paused, 507 if low on space, otherwise take the permit.
4. **Replay.** Reserve the event: 401 if already used, 503 if the cache is full.
5. **Send.** Send upstream once. The permit and the budget are released when the pod server answers or the exchange fails.

**What this changes:**
- Every refusal at steps 1 to 4 gives back what was taken before it. So 408, 503 and 507 use up nothing, and the identical bytes can be resent.
- The permit is held only across the upstream exchange, which the upstream timeout bounds, so a slow uploader cannot hold `drained` false.
- **Behaviour change:** a stalled *pod* body used to close the connection silently; it is now 408. The stall rule is unchanged for admission bodies, which still close with no answer. They were outside the lead's decision and are bounded at 64 KiB.
- `http::reason` gained `408 Request Timeout`.

**Tests:**
- New: `directory::an_upload_in_progress_holds_no_permit`. Half a write's body is sent, writes are paused, and the very first query reporting the pause has `drained=true`. The rest of the body is then sent and gets 503 with `Retry-After: 10`, and nothing is forwarded. After writes reopen, the identical bytes give 201.
- New: `limits::pod_body_past_the_whole_body_deadline_is_408_and_unspent`. The test uses a 300 ms stall timeout, a 600 ms deadline and one byte every 100 ms. The answer is 408 `request_timeout`, the budget is returned, and the identical bytes sent whole give 201.
- Changed: `limits::slow_head_and_stalled_body_are_closed`. A stalled pod body now expects 408; a stalled admission body still expects no answer.
- The budget tests are unchanged and still pass. The budget is still held while a body uploads, which `budget_is_returned_after_the_caller_leaves_mid_body` relies on.

**Gate output** (same `CARGO_TARGET_DIR`):
- `cargo fmt -p stratum-gate -- --check`: exit 0.
- `cargo clippy -p stratum-gate --all-targets -- -D warnings`: `Finished \`dev\` profile [unoptimized + debuginfo] target(s) in 1.31s`, exit 0.
- `STRATUM_TEST_POD_SERVER=… cargo test -p stratum-gate`: exit 0.
  - unit: `ok. 17 passed`;
  - main: `ok. 0 passed`;
  - gate: `ok. 48 passed`;
  - real_pod: `ok. 2 passed`;
  - doctests: `ok. 2 passed`.

  The gate suite was then run five more times, `ok. 48 passed` each time.
- `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps`: `Finished`, exit 0.

No new dependencies and no lines added to the root manifest.
