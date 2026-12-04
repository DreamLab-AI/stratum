# Step 3b-1 code review (cross-vendor)

Reviewed at commit ba06669 (HEAD of main), 4 December 2026, the code added in `91f966d..ba06669`, against the contract [step-3b.md](step-3b.md), revision 1, the parts it assigns to 3b-1 (custody, keystore version 2, the two signer sockets, `keymove`, signer recipients, `app_keys` in the directory, the gate's proxy listener, rate limits, store version 4, restore, readiness; E3b.1, 1a, 2, 2a, 3, 4, 8a, 9, 11a, 30, 31, 33, 35a). Reviewer: OpenAI Codex, which answered as `gpt-6-astra`, driven through the `consultant-codex` tool. The driver (a Claude session) did not review the code unprompted. It sent Codex one area at a time, then read the cited code in the main checkout for every finding that mattered most and gave each finding its own severity and verdict. The method is that of the [Step 3a code review](step-3a-code-review.md).

## How to read this

Verdicts: CONFIRMED means the driver read the cited code (or test) and saw it do what the finding says. PLAUSIBLE means the driver could not settle it by reading, or did not read it; the "Checked" column says which. REJECTED means the code plainly does not do it, does it by design, or the contract assigns it to another part. The severity is the driver's. Where it differs from Codex's, the table says "adjusted" and the detail gives the reason.

Severities: blocker means data of one tenant reaching another, deletion of the wrong data, or an authorisation bypass, by a path that needs no operator mistake. Major means a contract guarantee broken under a reachable interleaving, or a security expectation with no effective check. Minor means a narrow window, an unusual precondition, or a gap with little effect.

"Checked": **yes** means the driver read the cited code. **no** means Codex's account was not read. Every major finding is marked yes.

Findings that only restate an entry in the contract's "Accepted limits" or "Contract changes" were excluded. So were findings about 3b-2 and 3b-3 work (proxy, runner, jobs, leases, slots, the enforcement worker's container steps): the contract's split table gives them to later parts. Where Codex raised one, it is listed as REJECTED with that reason. Static review: the driver built and ran nothing, and Codex says it ran no cargo command either.

**No blocker was confirmed.** Codex reported none. Four majors stand (two in code, two in tests); Codex's other "major" code findings were reduced to minor or rejected, for reasons given in the detail.

## Findings

Code findings first, then findings about tests, then the rejected ones. Within each, by severity.

| ID | Severity | Verdict | Checked | Area | File:line | Defect |
|---|---|---|---|---|---|---|
| S01 | major | CONFIRMED | yes | controller, key sync | api/lifecycle.rs:127-131, 166, 214-218; api/public.rs:73-95; signer_client.rs:124-133 | A failed signer call after suspend, resume or remove is logged as "deferred" and never retried while the signer's boot identifier is unchanged. |
| S02 | major | CONFIRMED | yes | controller, boot | boot.rs:171, 236-258 | The controller will not start while the signer is unreachable, although the store already holds the node identity; `/readyz` cannot then report `degraded`. |
| S03 | minor (adjusted from major) | PLAUSIBLE | yes | controller, revisions | signer_client.rs:431-451, 327-340; store app_key.rs:909 | A stale-revision retry moves the signer past the store's `key_rev`; the directory lists a key only when `confirmed_rev = key_rev`, so such a key is never listed again. |
| S04 | minor (adjusted from major) | CONFIRMED | yes | controller, boot id | signer_client.rs:190-196, 294-374; api/public.rs:73-78 | A window call that sees a new boot id moves `last_boot` without a reconcile; confirmations are stamped with the boot of the first listing, not of the call that made them. |
| S05 | minor | CONFIRMED | yes | controller, readiness | api/public.rs:73-95 | Readiness-triggered reconcile can change what the directory lists without raising the directory revision. |
| S06 | minor | CONFIRMED | yes | controller, key sync | signer_client.rs:417-466 | A confirmation records the state the controller asked for, not the state the signer answered. |
| S07 | minor | CONFIRMED | yes | backup | backup.rs:102-120 | The backup manifest has no field for the export recipients' public values. |
| S08 | minor | PLAUSIBLE | no | verify-restore | restore.rs:281, 1156 | The report is built from undestroyed keys, so a destroyed key's installation is absent and a key's enabled flag stands in for the installation's state. |
| S09 | minor (adjusted from major) | CONFIRMED | yes | signer, revisions | custody.rs:456-470, 533 | A destroyed key's revision is forgotten: a delayed destroy at any revision is acknowledged, a delayed enable or disable is 404, not 409 `stale_revision`. |
| S10 | minor | CONFIRMED | yes | signer, destroy | keys.rs:457-466; custody.rs:527 | After a directory-sync failure, a retried destroy meets `ENOENT`, skips the sync and is acknowledged. |
| S11 | minor | CONFIRMED | yes | signer, create | custody.rs:400-403; keys.rs:438-451 | If the temporary-file unlink or directory sync fails after the hard link, the key exists on disk but is not adopted or listed, and a retry makes a second key. |
| S12 | minor | PLAUSIBLE | yes | signer, disable | custody.rs:495-518 | A failed disable write leaves memory disabled at the old revision while disk says enabled; a same-revision retry is acknowledged without a write. |
| S13 | minor | CONFIRMED | yes | signer, start | keys.rs:332, 474-503, 583 | The start scan collects every name and every damaged entry before the key limit is applied. |
| S14 | minor | CONFIRMED | yes | signer, routing | server.rs:331-334 | A body on `GET` or `DELETE` is refused 400 before the socket's route table is consulted, so a wrong-socket or unknown route with a body is 400, not 404. |
| S15 | minor | CONFIRMED | yes | signer, HTTP | http.rs:100 | `end + body_len` is unchecked; with `Content-Length: 18446744073709551615` it wraps in release and panics with overflow checks. |
| S16 | minor | CONFIRMED | yes | signer, body rule | wire.rs:530; custody.rs:716 | `"payload_sha256": null` on `GET`, `HEAD` or `DELETE` is accepted as absent. |
| S17 | minor (adjusted from major) | CONFIRMED | yes | keymove, controller | keymove.rs:194; boot.rs:165 | The refusal to start and the cleanup look only for the names `node-key` and `.node-key.tmp-*`. |
| S18 | minor (adjusted from major) | CONFIRMED | yes | keymove | keymove.rs:133, 148-155; keystore.rs:107 | The byte comparison is against the re-encoded key, not the source file's bytes; a non-canonical version 1 file (`v01`) is judged on a form it does not have. |
| S19 | minor (adjusted from major) | CONFIRMED | yes | keymove | keymove.rs:193, 208-209 | A temporary secret with a non-UTF-8 name is looked up under a lossy name; `ENOENT` counts as removed and the secret stays. |
| S20 | minor (adjusted from major) | CONFIRMED | yes | store, key reasons | app_key.rs:648-662 | `clear_app_key_disable_reason` accepts `withdrawal` and `application`, which the lifecycle treats as terminal. |
| S21 | minor (adjusted from major) | PLAUSIBLE | yes | store, audit | app_key.rs:451, 693 | Removing one of several reasons raises no key audit record. |
| S22 | minor (adjusted from major) | CONFIRMED | yes | store, audit | app_key.rs:346, 822; signer_client.rs:422 | Key audit records for restore and for destruction carry no operation. |
| S23 | minor (adjusted from major) | CONFIRMED | yes | gate, listener limits | lib.rs:650-651, 687; main.rs:50 | The proxy listener's 16 connections and 128 MiB are defaults; a flag or builder call can raise them above the member headroom the contract promises. |
| S24 | minor (adjusted from major) | CONFIRMED | yes | gate, routes | handler.rs:405-440 | A request to a tenant route path is 404 before the author is looked at, so an application key gets 404, not 403 `app_forbidden`. |
| S25 | minor (adjusted from major) | CONFIRMED | yes | deploy | Dockerfile:84-94; Cargo.lock:1838 | The deploy lockfile still records `0.1.0-alpha.2` workspace packages and the signer's old dependencies; the `--locked` build of alpha.3 cannot succeed. |
| S26 | minor | CONFIRMED | yes | deploy | Dockerfile:188; compose.yml:87-95 | The signer inherits the image's `VOLUME /var/lib/stratum`, an anonymous writable volume beyond its three mounts. |
| S27 | minor | PLAUSIBLE | no | deploy | compose.yml (`node`, `keymove`); README | No ordering or healthcheck ties the controller to a finished `keymove` or a live signer. |
| S28 | major | CONFIRMED | yes | e2e test E3b.11a | e2e/step3b1.rs:745, 862-890 | The end-to-end rate-limit test runs 20 s (negative) and 4 s (positive) against a specified 200 s, discards unexpected outcomes, and cannot show the cache never fills. |
| S29 | major | CONFIRMED | yes | gate and e2e tests E3b.9 | gate/tests/gate/app_keys.rs:225; e2e/step3b1.rs:394 | No test holds 16 connections on the proxy listener; the "Step 3a gate" compatibility check starts the current gate library with an empty `app_keys`. |
| S30 | minor | PLAUSIBLE | no | store test E3b.31 | migration_v3.rs:479 | The "Step 3a binary refuses version 4" check runs the current store against version 5, not a Step 3a binary against version 4. |
| S31 | minor | PLAUSIBLE | no | signer tests E3b.2, E3b.3 | keystore_v2.rs:87-130; keymove.rs:112, 188 | Kill points are planted files, not a killed writer (one real `SIGKILL` test exists for disable, binary.rs:98). |
| S32 | minor | PLAUSIBLE | no | controller and e2e tests E3b.4 | e3b1_signer.rs:150, 253; acceptance/secrets.rs:39; e2e/step3b1.rs:1116 | The orphan test builds its state with the controller stopped; the secret search does not cover controller memory or the signer's files; `verify-restore` challenge failure is not tested. |
| S33 | minor | PLAUSIBLE | no | e2e test E3b.33 | e2e/step3b1.rs:908-989 | The Compose test uses an indentation parser that misses long-form mounts and merges, and checks no process identity. |
| S34 | minor | PLAUSIBLE | no | signer tests E3b.1 | sockets.rs:104, 395 | The route inventory accepts any 404 on a route's own socket; the refusal table checks codes, not that nothing was signed. |
| S35 | minor | PLAUSIBLE | no | signer tests E3b.2a | sockets.rs:1166, 1185 | Connection, size and timeout limits are each tested on one socket only, after a sleep. |
| S36 | minor | PLAUSIBLE | no | signer and store tests E3b.30 | binary.rs:171-208; acceptance/app_keys.rs:83 | The secret search takes its needles after destroying the key; the audit test does not assert every field of every transition. |
| S37 | minor | PLAUSIBLE | no | tests E3b.8a, E3b.11a | step3b1.rs:158, 311; ratelimit.rs:353; tenant.rs:1254 | No assertion on the listing's children or the `profile/` grant; the limiter test does not assert surviving balances; the retry test compares header strings, not nonce tags. |
| S38 | minor | PLAUSIBLE | no | signer test | keystore_v2.rs:300-303 | A test returns silently when run as root. |
| S39 | minor | REJECTED | yes | controller, removal | api/lifecycle.rs:216; signer_client.rs:411 | Codex: removal destroys a key without a confirmed disable. The contract's "after disable is confirmed" attaches to withdrawal; the signer's destroy disables and closes windows itself. |
| S40 | major | REJECTED | yes | restore | main.rs:433; restore.rs:539 | Codex: restore loads decrypted keys into the controller process. The contract gives the `restore` service the `keys` mount and runs restore offline; it is the specified design. |
| S41 | major | REJECTED | yes | enforcement | api/lifecycle.rs:266; directory.rs:580 | Codex: `enforced` does not wait for the signer's disable. The contract assigns suspension's new steps and the extended `enforced` to 3b-2. |
| S42 | major | REJECTED | yes | keymove | keymove.rs:106, 208 | Codex: cleanup of `.node-key.tmp-*` can delete the only copy of a key. The contract requires that removal, and a temporary that was never linked to `node-key` was never in use. |
| S43 | minor | CONFIRMED | yes | backup | backup.rs:285-299 (unchanged since 91f966d) | The staged store snapshot and configuration are written unencrypted; only the keystore and the pod archive are `age`-encrypted. The contract's Restore bullet says the store and configuration go to the backup recipients. |

S43 was added after the first pass and so stands last. Counts: 43 findings. Blockers 0. Major 4 (S01 S02 S28 S29), minor 35, and four rejected (S39 to S42, three of them raised by Codex as major). By verdict: CONFIRMED 25, PLAUSIBLE 14, REJECTED 4. Of the four majors, two are code (S01 S02) and two are tests with no effective check (S28 S29).

## Detail: code findings

**S01 (major, CONFIRMED, checked).** `suspend`, `resume` and `remove` call `sync_owner_keys` after the commit and, on error, log "deferred" and carry on (api/lifecycle.rs:127-131, 214-218; resume at 166). Nothing schedules a retry. `readyz` reconciles only when `last_boot` differs from the signer's boot or `reconciled_boot` is unset (api/public.rs:73-78), and after one clean start `is_reconciled` stays true. Scenario: after a clean start, a transient socket error stops the disable that follows a suspension. The signer comes back with the same boot id. Every later `/readyz` is healthy, the key stays enabled at the signer, and a failed resume leaves a key disabled for good. The contract says the controller "retries the signer until it answers that the key is disabled at the current revision". The gate already drops the key because the directory excludes it and the owner is no longer `active`, so there is no signing path in 3b-1; that is why this is major and not higher. Once the proxy exists (3b-2), the signer's own state is the last line. Fix: record the key as unconfirmed (the store already has `confirmed_rev`) and have a worker, and `readyz`, reconcile whenever any undestroyed key has `confirmed_rev != key_rev`.

**S02 (major, CONFIRMED, checked).** `boot` calls `settle_key`, which returns an error if `GET /v1/keys` fails, then reconciles; both errors end the start (boot.rs:171, 236-258). The store already holds the node DID after the first start. A controller restart while the signer is down (a host reboot where the signer is slow, or stopped) leaves no `/readyz` and no directory endpoint; the gate's lease runs out and members' pod traffic stops. E3b.35a says the node is `degraded` when the signer is unreachable and that members' pod traffic does not depend on it. The test stops the signer under a running controller only. Fix: if the store has a node DID, start with `signer` degraded and let readiness reconcile (S01's worker).

**S03 (minor, PLAUSIBLE, checked).** `sync_owner_keys` answers `stale_revision` by retrying at the signer's revision plus one and records `resp.rev` as the confirmation, leaving the store's `key_rev` where it was (signer_client.rs:431-451). `reconcile_keys` does the same at 327-340. `directory_app_keys` requires `confirmed_rev = key_rev` (store app_key.rs:909). If the signer is ever ahead of the store, an enabled key is confirmed at a revision the store never raised and is never listed; nothing repairs it. Fail-closed, so minor. Codex's route to it (resume with two reasons) does not diverge in the code I read, since a retry at the same revision and state is idempotent at the signer; the unproven part is how the signer gets ahead. Fix: when the signer is ahead, raise the store's `key_rev` to the answered revision through a store function that audits it.

**S04 (minor, CONFIRMED, checked).** `open_window` writes `last_boot` when it sees a new boot id and reopens windows, but does not reconcile or clear `reconciled_boot` (signer_client.rs:190-196). The next `readyz` then finds `last_boot == boot` and skips its reconcile. Separately, `reconcile_keys` stamps every confirmation with the boot of its first listing (`boot_hex`), ignoring `resp.boot`; a restart between listing and a change is recorded under the old boot (294-374). The only callers of the window calls in 3b-1 are the test helpers `open_app_window` and `close_app_window` (server.rs:540-561); the code that opens windows for leases is 3b-2's. The reconcile path does track the boot, so E3b.2's reopen on a new boot is covered; the gap shows only when a window call is the first to see the new boot. That is why it stays minor. Fix: any answer with an unexpected boot marks the bridge unreconciled; stamp each confirmation with the answer's boot.

**S05 (minor, CONFIRMED, checked).** `readyz` calls `reconcile_keys` and may record a key as confirmed enabled, which puts it in `directory_app_keys`; it does not call `directory_changed()` as the explicit reconcile helper does (server.rs:574). The contract: "Every change to the list is a new revision." The gate sees the key at its next ordinary change. Delay only, never a key kept that should go.

**S06 (minor, CONFIRMED, checked).** In `sync_owner_keys` each branch stores `Enabled`, `Disabled` or `Destroyed` from the branch taken and takes only `resp.rev` from the answer (signer_client.rs:417-466). The signer answers the target state on success, so it holds today. Check `resp.state` and `resp.rev` against the request.

**S07 (minor, CONFIRMED, checked).** The contract says the export answer "names the recipients' public values so the backup manifest records them". `Manifest` has no such field (backup.rs:102-120) and `ExportResponse::recipients` (signer wire.rs:507) is not copied into it. No security effect; the administrator cannot later see from a backup which recipients its keystore was sealed to.

**S08 (minor, PLAUSIBLE, not read).** Codex: the `verify-restore` report is built from undestroyed keys, so a destroyed key's installation does not appear, and the "state" column is the key's. The contract: print "every installation with its owner, state and key reasons". The installation table exists in 3b-1 but no flow fills it, so only the fixture is affected today.

**S09 (minor, CONFIRMED, checked).** `change_key` for an unknown key (after destruction the entry is removed, custody.rs:533) answers `Destroy` with success at whatever revision the caller sent, and any other change with 404 (456-470). The contract: the signer "refuses a request at or below" the highest revision applied with 409. A delayed destroy at a lower revision is acknowledged with that revision. The key is gone either way, so the controller's state is not harmed; Codex called it major. Fix: keep a tombstone with the highest revision, or answer 409 `stale_revision` with state `destroyed`.

**S10 (minor, CONFIRMED, checked).** `KeysDir::remove` returns `Ok(false)` on `ENOENT` without syncing the directory (keys.rs:457-466). If the first call unlinked and then failed to sync, the retry reports success with the unlink possibly not durable. Contract: "Destroy unlinks the file and syncs the directory before it answers." Fix: sync on `ENOENT` too.

**S11 (minor, CONFIRMED, checked).** `create_new` links the file, then removes the temporary and syncs (keys.rs:438-451); an error there returns `Err`, and `create_key` answers 500 without adopting the record (custody.rs:400-403). The key is on disk, absent from `GET /v1/keys` until restart, and a retry makes a second key. The key list compared with the store at backup is then short by one. Needs a filesystem error after the link. Fix: treat the link as the commit point and adopt the key.

**S12 (minor, PLAUSIBLE, checked).** For disable and destroy the in-memory state is set to disabled before the write and kept if the write fails (custody.rs:495-518); the comment says this is deliberate (fail closed). The revision is put back. A retry at the same revision then meets the shortcut at 506 and is acknowledged without a write; a restart brings back the enabled record. The controller does not retry at the same revision, so I could not make it reachable from the callers; listed for the ordering rule.

**S13 (minor, CONFIRMED, checked).** `scan` pushes every name into `damaged` or `apps` (keys.rs:474-503) and the `MAX_APP_KEYS` test comes after (583). Only a keystore directory with abnormal contents triggers it; the volume is the signer's alone. Bound the scan.

**S14 (minor, CONFIRMED, checked).** `route` refuses a body on `GET` or `DELETE` before it matches the socket (server.rs:331-334). `GET /v1/keys` with one body byte on the application socket is 400, where the contract says every operation of the other socket is 404. No access gained. Move the check inside the matching routes.

**S15 (minor, CONFIRMED, checked).** `end + body_len` (http.rs:100) and the same sum at 71 and 110 are unchecked `usize` additions. The release profile has no overflow checks, so a huge `Content-Length` wraps and ends as a grammar refusal, not the oversize one; a build with overflow checks panics in the worker. No effect in the shipped binary beyond the wrong code. Use `checked_add`.

**S16 (minor, CONFIRMED, checked).** `payload_sha256` is an `Option<String>` with `#[serde(default)]`, so `null` reads as absent (wire.rs:530), and the body rule at custody.rs:716 then accepts it for the bodyless methods. The event still has no `payload` tag. The contract says the member must be absent.

**S17 (minor, CONFIRMED, checked).** `legacy_names` matches `node-key` and the `.node-key.tmp-*` prefix only (keymove.rs:194). The contract says "any key file or temporary secret". A key copied by hand to `node-key.old`, or a public-key-named file, passes the controller's start check. Every file this code or its predecessor writes is covered, so the precondition is an operator copy; Codex called it major. Fix: refuse any entry in `state` that parses as a keystore, and list unknown names.

**S18 (minor, CONFIRMED, checked).** `keymove` encodes the parsed source and compares the copy with that (keymove.rs:133, 148-155). The parser accepts a version written with a leading zero (keystore.rs:107, `parse` on digits). A hand-edited `v01` source and a `v1` copy in `keys` are judged equal, and the source is removed. The contract says "compare the bytes". No version 1 writer produces such a file. Fix: read the source bytes and compare them with the destination's.

**S19 (minor, CONFIRMED, checked).** `legacy_names` converts names with `to_string_lossy` and unlinks that name (keymove.rs:193, 208); a name with a non-UTF-8 byte maps to a different name, `ENOENT` counts as removed, and the secret stays; the controller then refuses to start on the lossy name and `keymove` cannot clear it. Needs a planted file. Fix: work on raw names.

**S20 (minor, CONFIRMED, checked).** `clear_app_key_disable_reason` checks only that the key is not destroyed and carries the reason (app_key.rs:648-662). Clearing `withdrawal` or `application` succeeds and audits `key.enabled`. The contract lets resume remove `suspension` and a restore resume remove `restore`; withdrawal destroys the key. The only caller is the function's own tests (a search found none in production code), so no path reaches it yet; 3b-2 will. Fix: refuse those two reasons in the store.

**S21 (minor, PLAUSIBLE, checked).** Removing a reason while another remains changes the row and audits nothing (app_key.rs:451, 693). The contract's audit column names `key.enabled`, written when the set becomes empty; E3b.30 says "every transition". The member's own resume record exists. Settle by stating the intent in the contract.

**S22 (minor, CONFIRMED, checked).** `key_detail` omits `operation_id` when it is `None` (app_key.rs:346), and the restore and destroy callers pass `None` (store app_key.rs:822; signer_client.rs:422). E3b.30 asks for actor, target, generation and operation. For system work the operation could be the restore's or the removal's own identifier.

**S23 (minor, CONFIRMED, checked).** The proxy body budget is capped against the global budget only (lib.rs:650-651) and the connection cap against 256 (687); `--proxy-body-budget-bytes` and `with_proxy_max_connections` take any value. The defaults are right. The contract states the 16 and the 128 MiB as the ceilings; an operator flag can remove the member headroom. Codex called it major; it needs a non-default flag. Fix: clamp to the contract's constants.

**S24 (minor, CONFIRMED, checked).** `classify` knows the admission prefix and pod paths and answers 404 for everything else (handler.rs:405-440). The contract has an application key on a tenant route as 403 `app_forbidden`, and an active member forwarded to `tenant.sock`. The tenant routes are 3b-2's; an application key gets no access either way. It stays here because the 3b-1 gate bullet states the rule and the gate recognises no tenant path; the admission-route case of the same rule is covered. Listed so the 3b-2 build adds the branch.

**S25 (minor, CONFIRMED, checked).** Dockerfile:94 builds with `--locked` against the deploy lockfile, which records `0.1.0-alpha.2` for the workspace crates (Cargo.lock:1838) and lacks the signer's current direct dependencies. The previous review noted the lock describes alpha.2 until release. Regenerate with `refresh-lock.sh` at release; until then the image cannot be built from the tree.

**S26 (minor, CONFIRMED, checked).** The node image declares `VOLUME ["/var/lib/stratum"]` (Dockerfile:188). The signer service uses that image, so Compose adds an anonymous volume at that path. It is not the controller's `state` volume, and it holds nothing the signer writes. Mount a tmpfs there for the signer or drop the declaration.

**S27 (minor, PLAUSIBLE, not read).** Codex: `keymove` is excluded from ordinary `up` and nothing orders the controller after it, so an upgrade that skips the step leaves the controller refusing to start (fail closed); the signer has no healthcheck. The README's Step 3b-1 section documents the order; the older sections do not mention it.

## Detail: tests

**S28 (major, CONFIRMED, checked).** E3b.11a names "six principals sending flat out for 200 s", the negative control in the same run. `e3b_11a_rate_limits_prevent_replay_cache_exhaustion_against_real_pod_server` does launch the real pod server with `SOLID_POD_NIP98_REPLAY_MAX_SIZE=1000` and the scaled limits, but the negative run is capped at 220 requests per principal or 20 s and the positive run at 120 requests or 4 s (step3b1.rs:862, 880). At 4 requests a second a 4 s run admits about 30 requests; the bound the contract derives (732 entries over 182 s) is never approached, so the test cannot show the cache stays below its size over the window the derivation covers. The counters are aggregate and a failed exchange is dropped (831), so a principal that is never refused 429, or many other errors, can pass. The 3b-1 build report lists the check as a scaled load test with a negative control and does not give the durations. Fix: run both loads for the full 200 s (or scale the window consistently and say so in the contract), count per principal, and fail on any unexpected status.

**S29 (major, CONFIRMED, checked).** E3b.9 asks for "a listener load test" and "a compatibility test with the Step 3a gate as built". `e3b_9_proxy_listener_body_budget_leaves_member_headroom` (app_keys.rs:225) holds body budgets, not connections; the only connection test (`limits.rs`) is on the member listener. Removing the proxy's 16-connection cap passes everything. The compatibility step at step3b1.rs:394 starts `stratum_gate::start`, the current library, with a directory holding an empty `app_keys`; a Step 3a parser that rejected the new field would not be caught, and the application-key case is not in the directory. The 3b-1 build report lists "16 connections, 128 MiB body budget" and "Step 3a gate compatibility" under E3b.9, so the report claims more than the tests show. Fix: hold 16 proxy connections, refuse the 17th, release one, check member headroom; run the pinned Step 3a gate binary against a directory that lists an application key.

**S30 to S38 (minor).** One line each, the scenario that still passes, then what settles it. S31 and S34 to S37 are Codex's reading of the cited lines; S28 and S29 are checked.

- S30. A historical binary that rewrites a version 4 database passes. Settle: run the pinned Step 3a binary against a copy and compare bytes.
- S31. Writing the temporary after the rename, or unlinking the source before the copy is durable, passes planted-file tests. Settle: kill a child at each write boundary and restart (the `SIGKILL` pattern at binary.rs:98).
- S32. A crash between key creation and its record is built by stopping a clean controller; the E1.12 search reads responses and logs, not memory or the signer's files; removing the application-key challenge from `verify-restore` still passes the happy path. Settle: inject the crash, search the signer's volume for copies, corrupt one proof and require failure.
- S33. A long-form `keys` mount on `node` passes the Compose test. Settle: parse the resolved configuration (`docker compose config`) and compare full mount, network and user sets.
- S34. A handler returning a different 404 on its own socket passes the inventory; a signer that signs and then errors passes the refusal table. Settle: assert exact status and body per route, and a counter at the signing step.
- S35. An unlimited admin socket passes; an application socket with no size limit passes. Settle: run each limit on each socket and synchronise on accepted connections.
- S36. A secret that leaks only while the key is live is not searched for; the audit test asserts that a record exists. Settle: take needles before the operations, assert every field.
- S37. A grant that offers `profile/`, or a listing that names more than the children, passes E3b.8a; the limiter test at ratelimit.rs:353 does not assert balances after a refusal; the retry test compares header strings, which differ by `created_at` alone. Settle: assert the listing and grants, the balances, and decode the nonce tag.
- S38. A root-run build silently skips the permission test. Settle: report a skip, or run the suite unprivileged.

Codex test points not listed as rows: E3b.1a (no negative schema matrix for the archive purpose) and E3b.2 (the stale-enable test does not check runtime state; the signer suite's window-restart test reopens windows by hand) are partial gaps, folded into S34 and S31. Codex's statement that no test starts the controller with planted legacy files is wrong: `e3b_3_controller_refuses_legacy_key_material_in_state_dir` (controller tests, e3b1_signer.rs:31) and the end-to-end `e3b_3_keymove_and_legacy_refusal_real_binaries` do, though only for the two names S17 covers. The controller-side reopen on a new boot has its own test per the build report (`e3b_2_signer_restart_boot_change_reopens_live_window`), which the driver did not read. E3b.2a's cumulative counters and ignored worker errors are folded into S35.

## Detail: rejected

**S39 (REJECTED).** The lifecycle table reads "destroyed | withdrawal (after disable is confirmed and no window is open), removal". The parenthesis goes with withdrawal, which 3b-2 builds. The signer's destroy sets the key disabled, clears its windows and unlinks it under the key's lock (custody.rs:496-533), which is stronger than a disable. The controller's removal path goes straight to destroy at the next revision.

**S40 (REJECTED).** `stratumd restore` decrypts the export in the controller binary's process. The contract's compose list says "The `restore` service gains `keys`" and restore is offline, taking an identity for the keystore recipients; nothing else can install the keys. The "controller never holds the node key" statement concerns the running service. Codex says the entry buffers are `Zeroizing`; the driver did not read `export.rs`.

**S41 (REJECTED).** The contract's split gives "suspension's new steps" and the extension of `enforced` to 3b-2. In 3b-1 the gate's refusal of the key follows the directory revision, which the suspension commit publishes before the signer is asked. S01 is the part of this that belongs here.

**S42 (REJECTED).** The legacy writer (keystore.rs:395-420) syncs a temporary and only then links it to `node-key`. A temporary with no `node-key` is a key that was never published, so no backup, signature or node identity depends on it. The contract tells `keymove` to remove such temporaries.

## Settled-question tests

The 3b-1 build report (`step-3b1-build.md`) and the signer build report (`signer-build.md`) state what covers each expectation. The driver read the 3b-1 report in full and `signer-build.md` only where searched (the E3b.2a row and the protocol summary). Against them:

- 3b-1 report, E3b.9: lists "16 connections, 128 MiB body budget" and "Step 3a gate compatibility" as covered. The tests hold body budgets only and compare against the current gate library (S29).
- 3b-1 report, E3b.11a: lists a scaled load test with a negative control and does not give its length; it is 4 s and 20 s, not 200 s (S28).
- 3b-1 report, E3b.31: lists "Step 3a open refuses schema 4"; the test uses the current store against a newer version (S30, Codex's reading).
- 3b-1 report, E3b.3: lists the controller's refusal of `node-key` and `.node-key.tmp-*`; the code does only that (S17).
- Signer report, E3b.2a: lists the saturation test (64 threads, disable and close each under 1 s) and a per-socket connection test; Codex found the first real and the second one-sided (S35).

## Areas Codex reported clean

Signer: separate accept loops, 32 workers per socket, five-second read budget, duplicate `Content-Length`, `Transfer-Encoding`, folded headers and pipelining refused; route inventory per socket otherwise exact; the signing checks (enabled, window for the named lease, method, origin, owner's pod, ACL exclusion, traversal and percent-encoding) under the key's lock; event kind, tag set, 16-byte nonce from the operating system's generator and the signer's own clock; ACL test results for `.acl`, `a.acl`, `a.acl/`, `a.ACL`, `profile/card.acl`, `reports.acl` and the root ACL; windows capped at 16 per key and application keys at 4,096; purpose kinds and tags and both-way separation; export takes no recipients, uses only the signer's post-quantum `age` recipients, and is refused without them; no hand-rolled primitive or bespoke envelope; no key byte in logs, errors or answers in the paths read; `signer-recipients` mounts `keys` only and the controller cannot reach the configuration.

Gate: absent `app_keys`; duplicate, bad-hex and wrong-type entries; a key in both roles refused in both while the rest of the directory is kept; application keys only on the proxy listener, member keys refused there; owner, path and ACL confinement; the after-body re-check under the permit lock; rate limits taken under the permit lock before the replay reservation; all-or-nothing token taking across the three buckets; integer nanotoken arithmetic with saturation; eviction only of full buckets, so no fresh burst; `Retry-After` in whole seconds; the client's fresh signature and five-retry bound with each wait capped at 30 s.

Store: literal version per migration step; one transaction for schema, data and the `store.migrated` entry; audit bytes preserved; second open changes nothing; all seven version 4 tables; the reason vocabulary; destroyed keys retained so none is reused; parameterised SQL and checked integer conversions; suspension adds its reason inside the member's transaction.

Controller: legacy-key refusal for the names it covers; node signatures for backup, restore proof and archive through the signer; backup checks the reconcile and the key comparison before publishing; restore installs every key disabled with the reason `restore`; verify-restore challenges the node key and every undestroyed application key. Deploy: signer `network_mode: none`, hardened, three mounts; the controller mounts `signer-admin` read-only and not `keys`; no other service mounts `keys` besides the profile-gated one-offs and `restore`, which the contract names.

## What ran

Codex was given a snapshot of ba06669 made with `git archive` into a scratch directory outside the repository (the `crates` and `deploy` trees, the contract, and the Step 3 evidence). No worktree was made and no repository file was written. Codex's working directory was not the snapshot, so each prompt named a home-relative path to it, told Codex to read nothing outside it, not to run cargo and not to repeat any absolute path. No host names, addresses, user names or e-mail addresses were sent. The "ontology" option was off. `producer_family` was `claude` on every call.

| # | Scope | Result |
|---|---|---|
| a | Signer: keystore, custody, revisions, export, purposes | Answered: S09 to S13 (5 findings). 12.23 USD. |
| b | Signer: sockets, bounds, signing checks, ACL test | Answered: S14 to S16. 7.07 USD. |
| c | `keymove`, controller boot refusal, signer recipients | Answered: S17 to S19, S42. 5.27 USD. |
| d | Controller, whole area | **Timed out at 180 s.** Re-run as d1 and d2. |
| d1 | Controller: `SignerBridge`, backup, restore | **Timed out at 180 s.** Re-run as d1a and d1b. |
| d1a | `signer_client.rs` and the store functions it calls | Answered: S03, S04, S06 and parts of S01. 3.23 USD. |
| d1b | `backup.rs`, `restore.rs` | Answered: S07, S08, S40. 3.78 USD. |
| d2 | Controller: lifecycle sync, boot, readiness, archive | Answered: S01, S02, S05, S39, S41. 7.95 USD. |
| e | Store: migration, transitions, audit | Answered: S20 to S22. 8.45 USD. |
| f1 | Gate: `app_keys`, proxy listener, confinement | Answered: S23, S24. 6.93 USD. |
| f2 | Gate: rate limits, client retry | Answered: no defects. 5.41 USD. |
| g | `deploy/` | Answered: S25 to S27. 5.94 USD. |
| h1 | Signer tests (E3b.1 to E3b.4) | Answered: S31, S34, S35, S36, S38 and parts of S32. 4.69 USD. |
| h2 | Controller, gate, store, e2e and client tests | Answered: S28 to S30, S32, S33, S37. 13.59 USD. |

Costs are as Codex reported them: twelve answered calls came to about 84.5 US dollars; the two timed-out calls reported no cost. The tool's 180 s limit applied whatever `timeout_ms` was passed; calls past 120 s moved to the background and still completed. Every answer came from `gpt-6-astra`. The driver was Claude (Sonnet).

## Not covered

- The driver built and ran nothing, and read no test output. Codex ran no cargo command.
- The driver read the code behind S01 to S07, S09 to S20, S22 to S26, S28, S29 and S43 (S12 and S21 in part). It did not read S08, S27, S30 to S38; the "Checked" column says which.
- `deploy/` was read for the signer, controller and gate services, the Dockerfile `VOLUME` line and the lockfile; image digests and `refresh-lock.sh` were not checked.
- Codex also said restore uses the backup identity only for pod data (restore.rs:515, 567); the driver did not read it. S43 is not a 3b-1 change: the same staging code is in `91f966d`. It is listed because the contract's Restore bullet words it differently from the code, so the contract or the code needs a decision.
- The contract's "Accepted limits" and "Contract changes" were read in full. None of the findings restates one.
- Host-run evidence (Compose with a real daemon, `docker inspect`, the E3b.33 host trial) was not examined; the build reports say the 3b-1 run was on the node daemon only.
- 3b-2 and 3b-3 expectations (proxy, runner, leases, jobs, slots, the enforcement worker's container steps) were out of scope, so S24 and S41 stand as notes for that build.
- The pod server (`solid-pod-rs-server`) is not in the repository; E3b.8a and E3b.11a rest on the upstream binary the end-to-end suite launches.
- Nothing outside this review file was edited, staged or committed. The scratch snapshot is in the session's scratch area, outside the repository.
