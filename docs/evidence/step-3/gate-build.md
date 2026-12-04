# Step 3a, wave 2: `stratum-gate` build report

Date: 4 December 2026. Scope: `crates/stratum-gate` only. Contract: [step-3a.md](../../expectations/step-3a.md), revision 3. Nothing is committed; every change is in the working tree. No other crate was edited.

## Outcome

- Every item in the brief is built and tested: the Step 3a directory, the lease measured from the sending of the poll, decisions 6, 8 and 9 for `suspended` and `over_quota`, the re-test under the permit lock, the unsigned profile read, the expired-lease rule, and Step 2 kept.
- **Tests:** 113 in all, up from Step 2's 84.
  - 30 unit tests (4 new).
  - 78 against stand-ins (24 new).
  - 3 against the real pod server (1 new).
  - 2 doctests.
  - Every Step 2 test passes with its assertions unchanged. Two kinds of edit were needed, both listed under [Step 2 tests touched](#step-2-tests-touched).
- **Dependencies:** none added. The profile read uses core's `profile_owner`, `PROFILE_CONTENT_TYPE` and `PROFILE_MAX_BYTES`; the state type is core's `DirectoryMemberState`; the `suspended` code comes from `ErrorCode::SUSPENDED`.
- **Code rules:** no `unsafe`, and no `unwrap` outside tests. Two new `#[expect(clippy::too_many_lines)]` attributes, each with a reason, both on tests: the E3a.13 table and the real-pod profile walk. One more is on a unit test, the re-test sequence.
- **Cryptography:** none was written.

## What was built

### 1. Directory parsing (`directory.rs`)

- `AnswerMember.state` is `DirectoryMemberState`, and `over_quota` is `#[serde(default)] bool`. Each member is stored as `Listed { state, over_quota }`.
- **An unknown state name** is kept as `Unknown`. That member alone is refused, in both roles; the rest of the directory is served.
- **A known state that is never listed** (`reserved`, `cancelled`, `removed`) still refuses the whole answer, as in Step 2. The gate then keeps its old directory until the lease runs out.
- **The membership rule is written once.** `Directory::requester` and `Directory::owner` return a `Standing`: `Admitted`, `Suspended`, `Unknown` or `Refused`. Decisions 6 and 8 and the re-test after the body all call them.

### 2. The lease from the sending of the poll (`clock.rs`, `poller.rs`, `directory.rs`)

- `Clock` gains `monotonic() -> Duration`.
  - `SystemClock` measures from a process-wide `Instant` origin, fixed at `start`.
  - `ManualClock` returns its counter as a `Duration`, so tests that move it also move the lease.
- The lease is held on that clock. Before each poll is sent, `poller::run` reads the clock and passes the reading to `State::apply(directory, sent)`, which sets `lease_until = sent + lease_secs`. Taint, replay and freshness stay on wall time.
- **One deadline** (`POLL_DEADLINE`, 45 s, which is the 30 s wait plus 15 s) wraps connect, send, head and the whole body. Before this change, the body had its own 60 s stall per read.
- A poll that misses the deadline is abandoned. Its answer is never applied.

### 3. Decisions (`handler.rs`)

- **Decision 6:** a `suspended` author gets 403 `suspended`. An unknown or unlisted author gets Step 2's 403 `forbidden`. A `provisioned` author on their own pod is admitted, as before.
- **Decision 8:** a `suspended` owner gets 403 `suspended` for every signed request, the owner's own included, and signed profile requests included. Otherwise, an `active` owner, or a `provisioned` owner who is the verified signer, is admitted. Any other owner, unknown or not listed, gets 404.
- **Decision 9, for `PUT`:** comes after Step 2's 413 from `Content-Length` and before the body budget is reserved or any body byte is read.
  - An owner marked `over_quota` gets 507 `insufficient_storage`, logged with decision `over_quota`.
  - Any body bytes that came with the head are discarded with the connection, as for 413.
- **What the contract's states table says still holds.** A removed member is not listed, so as owner it gets 404 and as requester it gets Step 2's 403 `forbidden`.

### 4. The re-test after the body, under the permit lock

`State::take_permit(now, Ends { requester, owner, access })` now runs for reads as well as writes. Under one lock, against the directory held now, it applies these checks in order:

1. The lease: 503 `gate_unavailable`.
2. `suspended` or unknown at either end: 403 `suspended`, logged with decision `suspended_after_body`.
3. A requester decision 6 would now refuse: 403 `forbidden`. An owner decision 8 would now refuse: 404.
4. A `PUT` to an owner now `over_quota`: 507.
5. For a write only, as in Step 2: paused (503 with `Retry-After`), then low space (507).
6. Then a permit is taken.

A read takes no permit. Any refusal here takes no permit and forwards nothing. A request that already holds a permit runs to its end.

### 5. The unsigned profile read (`handler.rs::profile`, `fetch_profile`)

**When it runs.** After decision 4, and before decision 5. Three conditions select it:

- the method is `GET` or `HEAD`;
- `head.get("authorization").is_none()`;
- `profile_owner(head.target.as_bytes())` matches the whole request target as received, query included.

Any `Authorization` field, even an empty or malformed one, goes to signed processing. The full parser has already run.

**Who is served.** The owner must be `provisioned`, `active` or `suspended` (`serves_profile`). Otherwise the answer is the gate's standard 404, the same bytes as below. That check comes before a slot is taken.

**Concurrency.** There are 32 slots (`MAX_PROFILE_READS`), taken with `try_acquire`. A 33rd read gets 503 `gate_unavailable`, logged as `profile_busy`.

**Upstream request.** Exactly these bytes:

```
<GET|HEAD> /pods/<pk>/profile/card HTTP/1.1
Host: <canonical authority>
Accept: text/turtle
Connection: close
```

There is no body. Nothing of the caller's passes: no `Authorization`, conditional field, range, cookie or other header.

**What the upstream answer must be.** In this order:

1. Status 200.
2. Exactly one `Content-Type`, equal to `text/turtle` (ASCII case-insensitive, no parameters).
3. `ETag` and `Last-Modified` each at most once. They are copied when present and never invented.
4. Size:
   - `GET`, stated length: over 64 KiB is refused before anything is read.
   - `GET`, chunked or close-delimited: read up to 64 KiB, and a chunk stating a larger size is never read (`Conn::read_chunk_up_to`).
   - `HEAD`: must state a `Content-Length` of at most 64 KiB.

Anything else is 404.

**The 200 answer:**

```
HTTP/1.1 200 OK
Content-Type: text/turtle
Content-Length: <n>
ETag: <upstream's>                 (when sent)
Last-Modified: <upstream's>        (when sent)
X-Content-Type-Options: nosniff
Content-Security-Policy: sandbox
Cache-Control: no-store
Connection: close                  (only when the connection ends)
```

The body follows for `GET` only. The framing field the gate adds is `Connection: close`, and only when the caller asked to close. `Content-Length` is one of the seven permitted fields. A 200 keeps the connection alive otherwise.

**Failures and limits.**

- **Upstream failure** (no connection, closed early, malformed head, body cut short): 503 `pod_unavailable`.
- **Deadline:** 10 s (`PROFILE_DEADLINE`), from the decision to forward until the answer is written. On expiry the connection is closed with no answer, logged as `profile_timeout`.
- **Nothing else is spent:** no write permit, no body budget, no replay entry. A later request on the same connection is judged on its own.

### 6. Expired lease

Decision 3 comes before the profile branch. So a gate whose lease has run out answers 503 `gate_unavailable` on every pod route, the unsigned profile read included. An expired lease serves nothing from a pod. 403 `suspended` comes only from a gate that holds the revision.

### 7. Step 2 kept

Every other decision, field filter, code and log field is as before. On signed routes, a pod server failure is still Step 2's 502 or 504. Only the profile route uses 503 `pod_unavailable`.

## The directory JSON the gate accepts

This is for reconciling with the controller.

```json
{
  "epoch": "<1..128 chars of [0-9a-f]>",
  "rev": 7,
  "lease_secs": 300,
  "canonical_origin": "https://stratum.example",
  "pod_writes": "open",
  "members": [
    {"pk": "<64 lowercase hex>", "state": "active"},
    {"pk": "<64 lowercase hex>", "state": "provisioned", "over_quota": false},
    {"pk": "<64 lowercase hex>", "state": "suspended", "over_quota": true}
  ],
  "limits": {"max_pod_body_bytes": 16777216, "admission_requests_per_minute": 30}
}
```

**Field rules:**

- `members[].state`: `provisioned`, `active` or `suspended` are served by the rules above.
- `over_quota`: a JSON boolean, optional; absent means `false`.
- Field names are unchanged from Step 2.
- `pod_writes` is `open`, `paused` or `low_space`.
- `lease_secs` is capped at 300.

**What refuses the whole answer.** Any of these, and the gate keeps what it held:

- a state of `reserved`, `cancelled` or `removed`;
- a non-string `state`;
- `over_quota` that is `null` or any other non-boolean;
- a key that is not lowercase hex of a valid point;
- a member listed twice;
- a bad epoch or origin;
- any missing required field.

If such answers persist, every tenant gets 503 once the lease runs out. The controller must therefore never list a member in a state that is not listed.

**What is tolerated:**

- Any other string state, such as `"frozen"`, is kept as unknown, and that member alone is refused.
- Unknown top-level fields and unknown member fields are ignored.

## Expectations and the tests that cover them

Integration tests are in `tests/gate/{suspension,profile}.rs`, unit tests in `src/directory.rs`, and the real pod server test in `tests/real_pod.rs`.

| ID or finding | What is shown | Test |
|---|---|---|
| E3a.2 | The lease runs from the sending of the poll. A poll sent at T0+100 is answered at T0+250; at T0+399 the gate serves, at T0+400 it answers 503 `gate_unavailable`. Under apply-time reckoning the lease would end at T0+550. One deadline covers head and body: a controller that trickles the body one byte per 100 ms has its poll abandoned and retried, and nothing is applied. Both tests were checked by mutation: restoring apply-time leasing, or the 60 s per-read body stall, makes them fail. | `suspension::e3a_2_lease_runs_from_the_sending_of_the_poll`, `suspension::e3a_2_one_deadline_covers_the_head_and_the_body`; unit `directory::tests::e3a_2_lease_runs_from_the_sending_of_the_poll` |
| E3a.3, D11 | For each of `GET`, `HEAD`, `PUT` and `DELETE`, five combinations are each 403 `suspended`, with zero upstream requests: B on their own pod, B on A's pod, A on B's pod, B's signed read and write of their own profile, and A on B's profile. A positive control on A's pod is forwarded. With the lease run out, signed requests and the unsigned profile read are 503 `gate_unavailable`. | `suspension::e3a_3_suspended_member_is_refused_in_both_directions`, `suspension::e3a_3_expired_lease_is_503_not_403` |
| E3a.6, D09 | B's own upload, A's upload into B's pod, and B's upload into A's pod, each in flight when B's suspension lands, are 403 `suspended` with decision `suspended_after_body`, never forwarded. A request already holding its permit completes with 201; the next is refused. | `suspension::e3a_6_own_upload_in_flight_when_the_suspension_lands`, `suspension::e3a_6_upload_into_and_from_a_member_suspended_mid_upload`, `suspension::e3a_6_request_holding_a_permit_completes`; unit `directory::tests::e3a_6_recheck_under_the_permit_lock` |
| E3a.12 | The unsigned `GET` is served for an `active`, a `provisioned` and a `suspended` owner, with exactly the permitted fields in order and the stored bytes. The answer is the same 404, byte for byte, for: a stranger, a removed owner, an unknown-state owner, and upstream 401, 404, 302, JSON-LD, `text/turtle; charset=…`, two content types, over 64 KiB by length, and over 64 KiB chunked. Against the real server, with the pod root private, a neighbouring private file is refused. | `profile::e3a_12_profile_is_served_for_listed_owners_with_exactly_the_permitted_fields`, `profile::e3a_12_every_refusal_is_the_same_404`, `real_pod::e3a_12_profile_read_through_the_gate_against_the_real_pod_server` |
| E3a.13, D15, D16 | 34 raw-byte rows, each with its Step 2 status and code, and zero upstream requests across the table:<br>- **401 unsigned:** `card.acl`, `card/`, `Card`, `card.ACL`, `profile/`, `profile`, `card.meta`, `card.meta.json`, a neighbour, the pod root, the root ACL, bare `?`, a query, an empty `Authorization` (on both `GET` and `HEAD`), a malformed `Authorization`, unsigned `PUT` and `DELETE`;<br>- **400 path shape or grammar:** `profile//card`, `./`, `x/../`, `%2e`, `card%00`, `#`, a body;<br>- **404:** an upper-case key;<br>- **405:** `POST`, `PATCH`, `OPTIONS`, `PROPFIND`, `TRACE`, `CONNECT`, and lower-case `get` and `head`.<br>A control row, the exact path, is 200. Against the real server, a public `acl:default` on `profile/` makes the pod server serve a neighbour unsigned when asked directly (200). Through the gate, the listing, the neighbour, `card.acl` and `card?x=1` are each 401. | `profile::e3a_13_raw_byte_refusal_table`, `real_pod::e3a_12_…` |
| E3a.14, D17, D18, D21 | The upstream head is asserted byte for byte while the caller sends two `Accept` fields, `If-None-Match`, `If-Match`, `Range`, `If-Modified-Since`, `Content-Type`, `Cookie`, `Origin`, `User-Agent` and `X-Forwarded-For`. `HEAD` is forwarded as `HEAD` and answered with a length and no body; a `HEAD` answer with no length, or over the limit, is 404. A card of exactly 64 KiB is served, both with a stated length and chunked. Upstream close, a short body or a non-HTTP answer is 503 `pod_unavailable`. The 33rd concurrent read is 503; the slots come back afterwards, and the same unsigned request is served twice, so no replay entry is made. An exchange past the deadline is closed with no answer and its slot returned. On one connection: unsigned, then signed and verified (forwarded with its `Authorization`), then unsigned, then a bad signature (401); and unsigned, then an unsigned neighbour (401). Against the real server: an owner-only ACL, a card rewritten as `text/plain`, and a deleted card are each 404, and private and deleted give the same answer. | `profile::e3a_14_*` (8 tests, including `e3a_14_one_log_line_per_profile_request`: exactly one log line when a read is served, refused or closed at the deadline, with no status on the last), `real_pod::e3a_12_…` |
| E3a.15, D20 (gate half) | A suspended owner's unsigned profile is served. Their other resources are 401 unsigned, and their signed profile read is 403 `suspended`. With no public card, the answer is 404. | `profile::e3a_15_suspended_owner_keeps_only_the_unsigned_profile` |
| E3a.17 (gate half) | A removed member is 404 as owner and 403 `forbidden` as requester. | `suspension::e3a_17_removed_member_is_404_as_owner_and_403_as_requester` |
| E3a.21 (gate half), D42, D44, D45 | A `PUT` to an over-quota owner is 507 on the head alone, answered while 90 announced bytes never arrive; this covers a smaller replacement, an ACL, the profile, and another member's write into that pod. A 413 from `Content-Length` comes first. `GET`, `HEAD` and `DELETE` are still forwarded, another tenant's `PUT` is unaffected, and suspension takes precedence. If the flag lands mid-upload, the request is 507 after the body; once the flag clears, the same bytes give 201. | `suspension::e3a_21_over_quota_put_is_507_without_reading_the_body`, `suspension::e3a_21_quota_flag_landing_mid_upload_is_507` |
| E3a.24, D05 | Directory parsing tests: `suspended` and `over_quota` are read, absent means false, an invented state is kept, `null` and non-boolean `over_quota` and non-string states are refused, and the three never-listed states are refused. Through the gate: B in an invented state is 403 as requester and 404 as owner and has no unsigned profile, while A and a third member D are served, in all three directions. An owner whose state becomes unknown mid-upload gets 403 `suspended`. | unit `directory::tests::e3a_24_reads_suspended_over_quota_and_unknown_states`, `standing_for_every_state`; `suspension::e3a_24_unknown_state_is_refused_in_both_roles_and_others_are_served` |
| D08 | A `provisioned` owner writes the card and `card.acl`; others get 404 on that pod. Suspended from `provisioned`, the owner gets 403; resumed to `provisioned`, they can write again. | `suspension::d08_provisioned_owner_writes_card_and_acl_and_resumes` |
| D02, F11 | Built as in E3a.2. | as E3a.2 |
| D10, F12 | No gate change was needed beyond the docs. A forwarded write that ends without an answer already taints the gate for 60 s (Step 2's `mark_unanswered`). The constant's doc already says that `UPSTREAM_TIMEOUT` bounds the response head and each read, not the pod server's work. | Step 2's `directory::upstream_timeout_on_a_write_is_504_and_taints` |
| D12, D19 | D12 is the host timing run, not this crate. D19 is the disclosure that the gate now makes; it is accepted in the contract. | — |

Not in this crate: E3a.4, E3a.5 and the end-to-end halves of E3a.6, E3a.15 and E3a.21 belong to `stratum-e2e`. The 2 s timing in E3a.6 is a host trial.

## Wire behaviour other crates depend on

- **New refusals:**
  - 403 `{"error":{"code":"suspended",…}}`;
  - 507 `insufficient_storage`, now also for an over-quota owner (message "the pod is over its storage quota");
  - 503 `pod_unavailable`, on the profile route only.
- **Unchanged Step 2 refusals:** 503 `gate_unavailable` for the 33rd unsigned read, and for `lease_expired`. Every refusal still closes the connection.
- **New log decisions:**
  - `suspended_requester`, `suspended_owner`, `suspended_after_body`, `over_quota`;
  - `profile`, `profile_owner_not_member`, `profile_not_served`, `profile_busy`, `profile_upstream_failed`, `profile_timeout`.

  A profile line has `route: pod`, the owner, and no requester. Each request writes exactly one line, as in Step 2 (E2.16). A line has a status only when an answer was written; a read closed at the deadline has none.
- **New public items:**
  - `Clock::monotonic` (required, so any other `Clock` implementation must add it; there is none outside this crate);
  - `MAX_PROFILE_READS`, `PROFILE_DEADLINE`;
  - `GateOptions::with_poll_deadline`, `GateOptions::with_profile_deadline` (for tests).
- **The directory request is unchanged:** `gate`, `wait`, `drained`, `tainted`, `epoch`, `after`.

## Step 2 tests touched

No Step 2 assertion was changed, so no row of "What this supersedes in Step 2" is used.

1. **`src/directory.rs` unit tests** `new_epoch_replaces_whatever_the_revision`, `lease_runs_out`, `permits_drained_and_taint` and `permit_tests_the_lease_at_the_time_it_is_taken`. The changes are at call sites only, and every assertion and number is the same:
   - `apply`, `lease_current` and `take_permit` now take a monotonic `Duration`, where they took a `UnixTime`;
   - `take_permit` also takes the request's two ends;
   - the justification is the contract's Suspension section ("the gate measures its lease on a monotonic clock") and the re-test under the permit lock.
2. **`tests/gate/common.rs`, the stand-in controller:**
   - `Controller::stop` now answers 503 to a poll that was parked before the stop, where it used to answer with a directory published after it.
   - Without this, `directory::controller_away_lease_and_new_epoch` failed: the poll parked at T0 survived the abort of the axum accept loop. When the test changed the directory, that stale handler answered it, and the gate correctly gave it a lease from T0, which had already expired. A real controller restart drops that connection.
   - The test is unchanged and passes.
   - Also added: `Dir.over_quota` (serialised only for listed keys) and `hold_next_answer`. Existing call sites are untouched.

## Gate output (read)

All commands ran with `CARGO_TARGET_DIR` set to a private target directory and `STRATUM_TEST_POD_SERVER` set, after the last edit.

`cargo fmt -p stratum-gate -- --check`: exit 0, no output.

`cargo clippy -p stratum-gate --all-targets --locked -- -D warnings`: exit 0.
```
    Checking stratum-gate v0.1.0-alpha.3 (…/crates/stratum-gate)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.41s
```

`RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-gate --no-deps`: exit 0.
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.32s
   Generated …/doc/stratum_gate/index.html
```

`cargo test -p stratum-gate --no-fail-fast`: exit 0.
```
     Running unittests src/lib.rs
test result: ok. 30 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.34s
     Running unittests src/main.rs
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/gate/main.rs
test result: ok. 78 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.59s
     Running tests/real_pod.rs
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.53s
   Doc-tests stratum_gate
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.26s
```

## Contract questions

Each was decided by the trust boundary and the simpler mechanism, and implemented as described.

**Membership and the re-test**

1. **An unknown state before and after the body.** The contract gives 403 `suspended` for "suspended or unknown" only at the re-test. At decisions 6 and 8 it says "any other author is treated as in Step 2" and "any other owner → 404". So before the body, an unknown state gets Step 2's 403 `forbidden` as requester and 404 as owner; at the re-test it gets 403 `suspended`. Either way it is refused in both roles, as E3a.24 requires.
2. **A member who disappears from the directory mid-upload** (removed) is not named by the re-test text. The re-test applies decisions 6 and 8 again: 403 `forbidden` as requester, 404 as owner. Forwarding a removed member's write would cross the trust boundary.
3. **The re-test also runs for reads.** A read has no body, so this changes no observable Step 2 behaviour. It keeps one path. A read still takes no permit.
4. **Order under the lock:** the lease, then `suspended` or unknown at either end, then the other membership refusals, then quota on `PUT`, then pause, then low space. The lease comes first so that 403 `suspended` only ever comes from a gate holding the revision. Suspension comes before quota, as the contract says. Both come before the pause, so a suspended member is not told to retry.
5. **Known but never-listed states** in an answer (`reserved`, `cancelled`, `removed`) still refuse the whole answer, as in Step 2. A controller that lists them is wrong, and only a name the gate does not know is tolerated per member.

**The profile read**

6. **The unsigned profile read on an expired lease is not served** (503 `gate_unavailable`). Decision 3 precedes the profile branch, which fits "an expired lease serves nothing from pods".
7. **The 33rd unsigned read** gets 503 `gate_unavailable`, the gate's existing code for its own capacity limits; the contract names no code. Upstream failure is `pod_unavailable`, as the contract says.
8. **`text/turtle` is matched exactly** (ASCII case-insensitive, no parameters). The pod server sends exactly that, and the answer always says exactly that.
9. **`HEAD` with no `Content-Length`, or with repeated `ETag` or `Last-Modified`, is 404.** The length must be known to be at most 64 KiB, and a repeated field cannot be copied faithfully. When `ETag` or `Last-Modified` is absent it is omitted; the real pod server sends no `Last-Modified`.
10. **What the 10 s covers.** It runs from the decision to forward (slot taken) until the 200 is written. Expiry closes the connection with no answer, read literally from "is closed". A 404 or 503 the gate writes itself uses the Step 2 per-write stall limit.
11. **The profile 404 is the gate's standard `not_found` refusal**, so like every refusal it closes the connection; a 200 keeps it alive. The contract asks only that the 404 be identical across cases, which it is, byte for byte.

**Timing and status codes**

12. **The poll deadline stays at 45 s overall.** F11 proposed 35 s. The contract's revision 3 instead makes the lease run from the sending of the poll, which makes the 310 s bound independent of how long the poll takes. The contract text is followed.
13. **Not adopted, because they are finding text the contract did not take:** D21's 502, D45's "507 before 413", D18's per-owner limits, F11's 35 s, and D05's `schema: 2`.
14. **Signed pod routes keep Step 2's 502 or 504** for pod server failures. Only the unsigned profile route uses 503 `pod_unavailable`.

## Needed from shared crates

Nothing. Core's `DirectoryMemberState`, `profile_owner`, the profile constants and `ErrorCode::SUSPENDED` were enough.

## Unfinished

Nothing in scope. Not run, as instructed: Docker, the host trial, `stratum-e2e`.
