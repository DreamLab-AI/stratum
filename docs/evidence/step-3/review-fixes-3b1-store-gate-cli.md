# Step 3b-1 review fixes: `stratum-store`, `stratum-gate`, `stratum-node-cli` (S20, S21, S22, S23, S24, S29 gate half, S30, S36 store half, S37 limiter and retry halves, two drifts)

Date: 4 December 2026. Scope: `crates/stratum-store`, `crates/stratum-gate` and `crates/stratum-node-cli` (`crates/stratum-node-core` needed no change), in the primary checkout, alongside three other engineers. Nothing is staged or committed. Findings: [step-3b1-code-review.md](../../expectations/step-3b1-code-review.md). Contract: [step-3b.md](../../expectations/step-3b.md) revision 1 (3b-1 parts) and [step-3a.md](../../expectations/step-3a.md) revision 5.

## Read first: what changed that other crates see

**Signature changes (one removal, the rest additive):**

- **`stratum_node_cli::exit::LEASE_EXPIRED` (37) is removed.** `exit::for_server_code("lease_expired")` now returns `UNKNOWN_SERVER_ERROR` (21). Exit code 37 is left unassigned, and 38 is not renumbered. `CliError::hint` no longer has a `lease_expired` entry. It now has a `gate_unavailable` entry. Nothing outside the client crate used the constant: a search of the whole repository found no other code reference.
- **`stratum-gate`, additive:**
  - New type `ProxyListen` (`Addr(SocketAddr)` or `Host { host, port }`, `FromStr`, `Display`, `From<SocketAddr>`).
  - New error `ProxyListenParseError`.
  - `GateOptions::with_proxy_listen_at(ProxyListen)` and `GateHandle::proxy_addrs() -> &[SocketAddr]`.
  - `StartError` (already `#[non_exhaustive]`) gains `ProxyLimit { limit, value, ceiling }` and `ProxyUnresolved { host, source }`.
  - `with_proxy_listen(SocketAddr)` and `proxy_addr()` keep their signatures. The e2e crate compiles unchanged (`cargo check -p stratum-e2e --tests`).
- **`stratum-store`, additive:** `Store::mark_all_app_keys_restored_with_operation(now, operation_id: &str)`. `mark_all_app_keys_restored(now)` is kept with the same signature. It is not marked deprecated: that warning would fail the controller's `clippy -D warnings`.

**Behaviour changes with unchanged signatures:**

- **`Store::clear_app_key_disable_reason` refuses `withdrawal` and `application`** with `AppKeyError::InvalidTransition`. It changes nothing and writes no record. No production caller exists today.
- **Gate start refuses raised proxy limits.**
  - `with_proxy_max_connections` above 16, or `with_proxy_body_budget_bytes` / `--proxy-body-budget-bytes` above 128 MiB, makes `start` fail with `StartError::ProxyLimit`.
  - Before, these were silently capped at 256 connections and the global body budget.
  - Lower figures still work.
- **Gate tenant route paths.** `/api/v1/catalogue`, `/api/v1/installations`, `/api/v1/installations/<id>` and `/api/v1/installations/<id>/<action>`, matched exactly with no query, are now recognised. On the proxy listener, or from a claimed author that is a listed application key, they get 403 `app_forbidden`. Anyone else still gets 404, and nothing is forwarded to `tenant.sock` in 3b-1. The request log has a new route class value, `"tenant"`.

**The flag form for the deploy engineer (`deploy/compose.yml`, not my file):**

```yaml
  gate:
    command:
      - --listen
      - 0.0.0.0:7461
      - --proxy-listen
      - gate-proxy-listener:7462        # resolved at start; every address bound
      - --bind-private-network
      # ... --upstream, --run-dir as now
    networks:
      gate-pod: {}
      gate-edge: {}
      proxy-gate:
        aliases:
          - gate-proxy-listener          # exists on proxy-gate only
```

- `--proxy-listen` accepts `IP:PORT`, `[IPv6]:PORT` or `HOST:PORT`.
- A host name is resolved once at start, and every address it resolves to is bound. All of them share the one 16-connection limit and the one body budget. A name that resolves to nothing stops the gate with `ProxyUnresolved`. Each address is subject to the loopback rule, so `--bind-private-network` is still needed.
- A network alias is scoped to its network, so from inside the gate it resolves only to the gate's `proxy-gate` address.
- **Not exercised under Docker** (no Docker in this work). The resolution path, the refusal and the shared limit are tested on the host loopback (below). The gate already reaches `--upstream pod:3000` by resolving the Compose name through tokio (`TcpStream::connect` on the `host:port` text, `upstream.rs`), so Compose names do resolve inside the gate image by the same resolver the new option uses (`tokio::net::lookup_host`). The host trial should confirm with `docker exec gate` and `ss -ltn` that 7462 is bound on the `proxy-gate` address only.

No new dependency (`tokio::net::lookup_host` comes from the existing `net` feature). No `unsafe`. Every new public item has rustdoc. `ProxyListen` and the new store method have compiling examples.

## Outcome

| Finding | Verdict | Test (fails before, passes after) | Mutation or evidence |
|---|---|---|---|
| S20 | Confirmed, **fixed** | `acceptance::review_fixes_3b1::s20_withdrawal_and_application_cannot_be_cleared` | Before: "withdrawal is not cleared … left: Ok(AppKey { … reasons: [Application] … })" |
| S21 | Confirmed (no record), **contract ambiguous: needs the lead**. Behaviour pinned | `…::s21_removing_one_of_two_reasons_writes_no_key_record` | Pins today's reading; see below |
| S22 | Confirmed, **fixed in the store for restore**; destroy call sites **need the lead** | `…::s22_restore_with_an_operation_records_it`; `…::s36_every_key_record_carries_every_field` (record 4) | Mutation M7 (the new method passes `None`): both fail |
| S23 | Confirmed, **fixed** (refuse at start) | `proxy_listener::s23_proxy_limits_above_the_contract_are_refused_at_start` | Mutation M1 (check removed): fails "17 proxy connections refused: GateHandle { … }" |
| S24 | Confirmed, **fixed** | `proxy_listener::s24_application_key_on_a_tenant_route_is_app_forbidden` | Mutation M4 (tenant paths not recognised): fails "/api/v1/catalogue: application key, member listener" (404, not 403) |
| S29 (gate half) | Confirmed, **test added** | `proxy_listener::s29_proxy_listener_holds_16_connections_refuses_the_17th_and_members_are_served` | Mutation M2 (no proxy permits): fails "the 17th proxy connection is not served while 16 are open" |
| S30 | Claim confirmed (the test runs the current store against version 5). **The behaviour holds**, verified out of tree against the Step 3a store. A committed test **needs the lead** | Scratch check, below | Mutation in the Step 3a copy (newer file taken as current): exit 1 |
| S36 (store half) | Confirmed, **test repaired** | `…::s36_every_key_record_carries_every_field` | M5 (suspension records drop `operation_id`) and M6 (all key records drop `installation`) fail it. The old `e3b_30_…` and `suspend_resume_…` tests pass under both |
| S37 (limiter) | Confirmed, **test added** | `ratelimit::tests::e3b_11a_a_refusal_leaves_every_balance_unchanged` | M8 (principal charged before the refusal test): fails "b never charged". The old `peek_consumes_nothing_and_refusal_is_atomic` passes under it |
| S37 (retry) | Confirmed, **test repaired** | `tenant::e3b_11a_pod_429_retries_with_fresh_nonce_up_to_five_times` | M9 (fixed nonce in `client::sign`): fails "every retry carries a fresh nonce tag" |
| Drift: client `lease_expired` → 37 | Confirmed, **removed** | `tenant::lease_expired_is_not_a_client_code`; `tenant::gate_unavailable_and_pod_unavailable_have_their_own_exit_codes`; `lifecycle::the_new_error_codes_map_to_their_exit_codes_with_a_hint` | Before: "left == right failed: error: lease_expired: m" (exit 37, not 21); "gate_unavailable: error: gate_unavailable: the gate_unavailable message" (no hint) |
| Drift: proxy listener on all interfaces | Confirmed (an address was the only form), **option added** | `proxy_listener::proxy_listen_host_binds_every_resolved_address_under_one_limit`; `…::proxy_listen_host_that_resolves_to_nothing_is_refused`; unit `tests::proxy_addresses_share_one_connection_limit` | M3 (one semaphore per address): the unit test fails |

Every mutation was reverted. A search for the mutation markers in the edited sources finds none.

## Per finding

### S20: clearing a terminal reason. CONFIRMED, FIXED

- **Claim checked.** `clear_app_key_disable_reason` tested only "not destroyed" and "holds the reason". The contract's row "reason removed" (step-3b.md, application key states) lets resume remove `suspension` only, and the owner's resume after a restore remove `restore` only. `withdrawal` leads to destruction. Nothing removes `application`, since a new version is a new application.
- **Fix.** The store refuses any reason other than `suspension` and `restore` before writing, using the existing `InvalidTransition`. The rustdoc says so.
- **Test.**
  - Clearing `withdrawal` or `application` on a key that holds both, and a lone `withdrawal` (which would otherwise have re-enabled the key), is refused. The row is unchanged and the audit length is unchanged.
  - Positive control: `restore` and `suspension` still clear, and the key is enabled again.

### S21: removing one of several reasons writes no record. CONFIRMED, CONTRACT AMBIGUOUS

- The code does what the finding says. One reading of the contract supports it: the "reason removed" row names `key.enabled`, written "when the set becomes empty". E3b.30's "every transition is audited" supports the other.
- No audit action fits a partial removal, and the brief forbids inventing one.
- `s21_removing_one_of_two_reasons_writes_no_key_record` pins today's behaviour. Suspending, then resuming a key that also holds `application`, writes `member.resumed` and no key record, and leaves the key with `[application]`. If the lead settles the contract the other way, this test is the one to change.

### S22: key records without an operation. CONFIRMED; STORE PART FIXED

- **Checked.** `key_detail` omits `operation_id` when given `None`. Restore (`mark_all_app_keys_restored`) and destruction from the controller (`signer_client.rs`, two call sites) pass `None`. Suspend and resume already pass the member operation's ID.
- **Store fix.** `mark_all_app_keys_restored_with_operation(now, operation_id)` records the identifier on every `key.disabled` (`reason = restore`) record. The old method delegates with `None`, and its rustdoc points at the new one.
- `mark_app_key_destroyed` already takes `Option<&str>`. Whether the destroy records carry an operation depends on the controller's call sites. See "Needs the lead".

### S23: proxy limits could be raised. CONFIRMED, FIXED

- **Checked.**
  - The body budget was `min(option, global)`.
  - The connection cap was `min(option, 256)`.
  - `--proxy-body-budget-bytes` and `with_proxy_max_connections` took any value.
- **Fix.** `start` now refuses any figure above `MAX_PROXY_CONNECTIONS` (16) or `DEFAULT_PROXY_BODY_BUDGET_BYTES` (128 MiB), with `StartError::ProxyLimit`, which names the limit, the value and the ceiling.
  - I chose refusal over clamping because a clamp hides an operator's wrong flag. A refusal is also testable through the public API.
  - Lower figures keep working. Existing tests use 128 bytes.
  - The rustdoc for both constants, both builders, the flag help and the crate's "Bounds" section are updated.
- **Test.** 17 connections are refused with exactly `{connection limit, 17, 16}`. 128 MiB + 1 is refused with `{body budget, …}`. The ceilings themselves start, and so does (1, 128).

### S24: application key on a tenant route path. CONFIRMED, FIXED

- **Checked.** `classify` knew only the admission prefix and pod paths, so every tenant path was 404 before the author was read.
- **Fix.**
  - `is_tenant_route` recognises the exact grammar of step-3b.md "Tenant routes": `/api/v1/catalogue`, `/api/v1/installations`, and `/api/v1/installations/<id>[/<action>]`, where each segment is `[a-z0-9-]+`. It rejects a lexical prefix, a trailing `/`, an extra segment and any query.
  - After `Host`/`Origin` and the directory check (the order admission routes already use), the proxy listener answers 403 `app_forbidden`. On the member listener, a claimed author that is a listed application key, or a key listed in both roles, gets 403 `app_forbidden`. Everyone else gets 404, as before.
  - Nothing is forwarded, because forwarding tenant routes is 3b-2's.
- **Test.**
  - Four tenant paths: an application key gets 403 `app_forbidden` on both listeners, and a member gets 404.
  - Five near-miss paths get 404 for the application key: `installationsX`, a trailing `/`, an extra segment, an upper-case segment and a query.
  - `tenant.sock` received nothing.
  - The log shows `"route":"tenant"`.

### S29, gate half: a real proxy listener load test. CONFIRMED, TEST ADDED

- **Setup.** Rate limits are off and the upstream holds every exchange. 16 application-key GETs with distinct nonces go to the proxy listener, and the test waits until the upstream has received all 16. Synchronisation is on that condition, not a fixed sleep.
- **Steps:**
  1. The upstream switches to answering at once.
  2. A 17th proxy connection writes a request and gets no byte back within 500 ms. The upstream count stays at 16, so nothing was forwarded.
  3. A member's signed GET on the member listener is answered 201 meanwhile.
  4. The 16 are released and each completes with 201.
  5. The 17th is then served (201) and forwarded.
- The 128 MiB half was already covered by `app_keys::e3b_9_proxy_listener_body_budget_leaves_member_headroom` (scaled figures).
- The e2e half of S29 (the Step 3a gate as built against a directory listing an application key) belongs to the e2e engineer.

### S30: "a Step 3a binary refuses version 4". CLAIM CONFIRMED, BEHAVIOUR VERIFIED OUT OF TREE

- **Checked.** `migration_v3::e3a_23_a_newer_file_is_refused_unchanged` runs the current store against `DB_SCHEMA_VERSION + 1` (5). No test runs Step 3a code against version 4.
- **What I ran.** No git command that writes was used.
  1. The Step 3a tree (commit b9e1712, `DB_SCHEMA_VERSION = 3`) was extracted with `git archive` into a scratch copy outside the repository.
  2. A scratch example in that copy calls Step 3a's `Store::open` and `Store::open_read_only`. It was built `--offline --locked`.
  3. Two version 4 files were made by the current store: the committed `step3.db` fixture migrated in place (22 audit records), and a fresh database. Both were WAL-checkpointed and copied, and their SHA-256 values recorded.
- **Result.**
  - Both open paths answered `Err(UnsupportedSchema { found: 4, supported: 3 })` for both files, and the example exited 0.
  - `sha256sum -c` gave OK for both files, and the `-wal` files are empty. The `-shm` files are SQLite's shared-memory index, created by any WAL open.
- **Mutation.** In the Step 3a copy, a newer version was taken as `Probe::Current`. Both opens then answered `Ok(())` and the example exited 1. The bytes were still unchanged, so the refusal check, not the byte comparison, is what catches that mutation.
- **Not committed.** A committed regression test needs a pinned Step 3a binary that the repository can build or fetch. See "Needs the lead".

### S36, store half: assert every field of every key record. CONFIRMED, REPAIRED

- **Checked.** `e3b_30_key_transitions_are_audited_and_failed_guards_write_nothing` asserts target, generation and operation on `key.created` only, and the action plus reason elsewhere. The suspension, resume and restore records were asserted nowhere.
- **Test.** `s36_every_key_record_carries_every_field` drives one key through create, enable, suspend (via `suspend_member`), resume (via `resume_member`), restore (the new method), the owner's resume after restore, withdrawal and destruction. For each of the 8 records it compares:
  - the action and the actor;
  - the whole detail map for equality: target, installation, owner, generation, rev and `operation_id`, plus `reason` on a disable, and nothing else.
- **Mutations.**
  - M5: suspension records lose `operation_id`. The test fails at record 2.
  - M6: every key record loses `installation`. The test fails at record 0.
  - The two older tests pass under both mutations.

### S37, limiter half: balances after a refusal. CONFIRMED, TEST ADDED

- **Checked.** `peek_consumes_nothing_and_refusal_is_atomic` compared only a peek with the refusal.
- **Test.** At a fixed instant there are three cases, one per refusing bucket. Each asserts the exact whole-token balance of the principal's bucket, the application keys' bucket and the node's bucket after the refusal:
  - **Node bucket refuses.** The refused principal's bucket is never created (never charged). The admitting principal keeps 3 of 5.
  - **Principal bucket refuses.** The node bucket stays at 9 of 10.
  - **Application keys' bucket refuses.** Neither the refused key's bucket nor the node's is charged. A member is still admitted and charged (node 8).
- **Mutation M8.** The principal's token is taken before the refusal test (and not after). The new test fails ("b never charged"), and so does `e3b_11a_token_buckets_enforce_exact_bounds`. The older atomicity test passes.

### S37, retry half: compare nonce tags. CONFIRMED, REPAIRED

- **Checked.** The test compared whole `Authorization` strings. In its first half the attempts are a second apart (`Retry-After: 1`), so `created_at` alone makes the strings differ.
- **Fix.** `nonce_tags` decodes each `Nostr <base64>` value. It asserts exactly one `["nonce", <32 lower-case hex>]` tag per event and compares the set of nonce values: 3 distinct in the first half, 6 in the second.
- **Mutation M9.** A fixed nonce `[7; 16]` in `client::sign` makes the test fail at the first half's assertion.

### Drift: `lease_expired` mapped to exit 37. CONFIRMED, REMOVED

- **Checked.**
  - The gate sends 503 `gate_unavailable` for an expired lease. `Refusal::lease_expired()` builds `unavailable(…, "lease_expired")`, so `lease_expired` appears only as the log decision.
  - step-3a.md revision 5 says the same: "`lease_expired` was never a wire code".
  - The client still mapped `lease_expired` to 37, with a hint, help text and tests.
- **Fix.**
  - Removed: the constant, the mapping, the hint, the module table row, the `--help` entry, the README row and the README sentence.
  - The module docs and the README note that 37 is unassigned and why. 38 is unchanged.
  - New `gate_unavailable` hint: "the gate cannot serve this request now: pod writes are paused for a backup or archive, or the gate has not heard from the node's controller in time; nothing was forwarded. Retry shortly; if it persists, the operator should check that stratumd is running".
  - `GATE_UNAVAILABLE`'s rustdoc and the README row say the same.
  - The README's hint list also gained `app_forbidden` and `rate_limited`, which already had hints.
- **Tests.**
  - Through the stand-in gate, `gate_unavailable` exits 26 with a hint that names the controller case, "nothing was forwarded" and "Retry shortly".
  - `lease_expired` exits 21 with no hint, and `for_server_code("lease_expired") == UNKNOWN_SERVER_ERROR`.
  - The lifecycle table test now carries `gate_unavailable`.
  - The doctest asserts the new mapping.
- **Scope note.** step-3b.md (lease view, and the enforcement timing table) has the 3b-2 **proxy** answering job containers with 503 `lease_expired`. That is the proxy's wire towards jobs, not the gate's towards the member's client, so it does not bear on the client.

### Drift: proxy listener bound on all interfaces. CONFIRMED, OPTION ADDED

- **Checked.**
  - `--proxy-listen` took a `SocketAddr` only.
  - In Compose the gate's addresses are not fixed, so the deploy could only write `0.0.0.0:7462`. That binds the listener on `gate-pod` and `gate-edge` as well, against the contract's "a second listener, on `proxy-gate` only".
- **Fix.** `ProxyListen` accepts a host name, resolved once by `start`.
  - Every distinct address it resolves to is bound, in resolution order.
  - Each is subject to the loopback/private-network rule.
  - All share **one** semaphore. Otherwise a name with two addresses would give 32 connections.
  - An error or an empty answer gives `StartError::ProxyUnresolved`.
  - The host form is validated: DNS characters only, no leading or trailing `-`/`.`, at most 253 bytes, and not all digits and dots.
- **Tests.**
  - `localhost:0` binds and serves the proxy listener. On this test host the resolver answers 127.0.0.1 only. Holding 16 there refuses a 17th.
  - `stratum-gate-test.invalid:7462` is refused with `ProxyUnresolved`.
  - Ten malformed values do not parse, and `[::1]:7462` parses as an address.
  - `0.0.0.0:0` without the assertion is `NotLoopback`.
  - The unit test `proxy_addresses_share_one_connection_limit` binds 127.0.0.1 and 127.0.0.2 through the same path `start` uses after resolving. It waits until the shared semaphore shows 0 permits with 16 idle connections spread over both. It then checks that a further connection on either address gets no answer, and that both are answered once two of the 16 close.
- **Mutation M3.** With one semaphore per address, the unit test fails (the shared permits never reach 0).
- **Why the unit test is needed.** On this host `localhost` resolves to one address, so the integration test alone could not show the sharing. That is why the unit test exists.

## Checks

All run with this work's own target directory, after the last edit. The pinned pod server binary was given to the tests that start one.

| Check | Result |
|---|---|
| `cargo fmt -p stratum-store -p stratum-gate -p stratum-node-cli -p stratum-node-core -- --check` | clean |
| `cargo clippy -p … --all-targets --locked -- -D warnings` | clean (exit 0) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p … --no-deps` | clean (exit 0) |
| `cargo test -p … --no-fail-fast` | **728 passed, 0 failed, 0 ignored** (exit 0) |
| `cargo check -p stratum-e2e --tests` (another engineer's crate, against my gate API) | compiles |
| `cargo check -p stratum-controller --all-targets` (the store's caller, with that engineer's edits in progress) | compiles (exit 0) |

Test counts by crate, unit, integration and doc tests together:

| Crate | Tests |
|---|---|
| `stratum-store` | 149 (the permissions test re-runs itself as a child process, so its result line appears twice in the log) |
| `stratum-gate` | 135 |
| `stratum-node-cli` | 226 |
| `stratum-node-core` | 218 |

New tests:

| Crate | Count | Tests |
|---|---|---|
| Store | 4 | the `review_fixes_3b1` module |
| Gate | 8 | 6 integration in `tests/gate/proxy_listener.rs`, 2 unit, plus the `ProxyListen` doctest |
| Client | 1 | `lease_expired_is_not_a_client_code`; two other tests renamed or repaired |

## Needs the lead

1. **S22, controller call sites** (`crates/stratum-controller/src/signer_client.rs`, `restore.rs`):
   - `restore.rs` should call `mark_all_app_keys_restored_with_operation` with the restore's own identifier. The restore record already names the manifest event, which could serve.
   - `sync_owner_keys` (after removal) should pass the removal's operation ID to `mark_app_key_destroyed`. The route has it in its `Mutation`, but `sync_owner_keys` does not take it today.
   - The reconcile path that destroys a destroy-pending key after a restart has no operation to pass unless the store persists the removal's operation on the key. That is a schema 4 change (a column on `app_key`), and I did not make it: schema 4 is E3b.31's surface and the controller is mid-edit.
   - Once the restore caller has moved, the old `mark_all_app_keys_restored` can be removed. The crate is unpublished.
2. **S21: settle the contract.** Either "a removed reason that leaves others writes no key record (the member's record covers it)", or name an action for it. The pinned test follows whichever is chosen.
3. **S30: a committed test needs a pinned Step 3a binary.** The out-of-tree recipe above works: `git archive b9e1712`, build Step 3a's store, open a version 4 copy read-write and read-only, compare the bytes. Making it a repository test needs a decision on where the pinned binary or tree comes from. The e2e half of S29 (the Step 3a gate as built) needs the same decision.
4. **Deploy (`deploy/compose.yml`): use the host-name form.** Use the YAML under "what other crates see". Confirm in the host trial that 7462 is bound on the `proxy-gate` address only.
   - The gate's `networks:` changes from a list to a map so it can carry `aliases`.
   - The e2e Compose test (E3b.33, the indentation parser S33 describes) asserts the gate's networks and `--proxy-listen`. It may stop seeing `proxy-gate` once that is a map key, so it should change together with the compose file.
5. **Member listener reachable from `proxy-gate` (not changed).**
   - `--listen 0.0.0.0:7461` in a container on three networks is also reachable from `proxy-gate`.
   - Application keys are refused there (403), but a compromised proxy can open and hold member-listener connections. Those count only against the global 256, so they get past the proxy listener's 16 and take member headroom.
   - The same host-name form could bind `--listen` to a `gate-edge` alias. The published port has to reach that address, which needs a host trial. I did not change `--listen`.
6. **Lowered global body budget (noted, not changed).**
   - The proxy budget is `min(proxy figure, global figure)`, so an operator who lowers `--body-budget-bytes` below 512 MiB shrinks member headroom below 384 MiB. At 128 MiB or less, the proxy can take all of it.
   - The contract states the member headroom against the default global figures only, so this is not a contract breach. A refusal of `global − proxy < 384 MiB` would be the strict reading if the lead wants it.
7. **The 3b-2 proxy and `lease_expired`.** step-3b.md has the proxy answer jobs 503 `lease_expired`. If that code should be in `stratum-node-core`'s `ErrorCode` list of new codes, it is missing there and from the contract's "New error codes" line. It does not affect the member's client.
