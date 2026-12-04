# Step 2 code review (cross-vendor)

Reviewed at commit 9137098 (HEAD of main), 4 December 2026. Reviewer: OpenAI Codex, which answered as `gpt-6-astra`, driven through the `consultant-codex` tool. The driver (a Claude session) did not review the code itself. It checked each Codex claim by reading the cited lines and gave each a verdict.

Verdicts: CONFIRMED means the driver read the cited code and saw it do what the finding says. PLAUSIBLE means the driver could not settle it by reading. REJECTED means the code plainly does not do it. No finding was rejected. Where the driver changed Codex's severity, the table says "adjusted" and the detail gives the reason. No finding is a blocker, and Codex reported none.

Findings that only restate an accepted limitation in the contract's "Contract changes" table were excluded. Static review only: nothing was built or run.

## Findings

| ID | Crate | File:line | Severity | Verdict | Defect | Failure scenario |
|---|---|---|---|---|---|---|
| K01 | controller | api/admin.rs:240-259 (`backup`) | major | CONFIRMED | Gate identity and taint are checked only while waiting for the drain, never after the archive is built. | Gate A drains; A restarts during archiving and B reports a new boot id with `tainted=true`; the backup still records success instead of 503 `gate_unavailable` (E2.23). |
| K02 | gate | handler.rs:374-376, 463-465; directory.rs:280-287 (`pod`, `take_permit`) | major | CONFIRMED | The lease is tested once before the body is read. `take_permit` does not test it. | Last directory at t=1000, controller stops; a signed PUT starts at 1299, finishes its body at 1305 and is forwarded after the lease expired (E2.14). |
| K03 | controller | restore.rs:647-648, 669 (`install_pods`, `commit`) | major | CONFIRMED | If `sync_dir` or `remove_dir(staged)` fails after the renames, `install_pods` returns `Err` before its list of installed paths. The `?` in `commit` skips rollback. | Pod entries are installed, then `sync_dir` fails; restore reports failure but the pod directory is populated, and a retry fails the empty-directory check (E2.24). |
| K04 | controller | restore.rs:904; main.rs:109-112, 276 (`verify_restore_with_pods`) | major | CONFIRMED | `--pod-data-dir` is optional. Without it the check of pod directory and root ACL is skipped, and the command prints `verified`. | Restore, delete the pod directories, run `verify-restore` without the flag; exit 0 (E2.24). |
| K05 | gate | handler.rs:374, 463-471; replay.rs:62-77 (`pod`, `ReplayCache::reserve`) | major | CONFIRMED | `reserve` receives `now` captured at the start of the request. The upload may take up to 300 s. | Event created at 1000 is presented twice; the first is reserved and purged at 1061 by an unrelated request; the second finishes uploading at 1062 and reserves with `now=1000`, so it is forwarded (E2.13). The pod server's own replay check still refuses it. |
| K06 | gate | upstream.rs:216-259; http.rs:447-449 (`relay`, `Conn::write_all`) | major | CONFIRMED | Writes to the caller have no deadline. The upstream timeout does not cover them. | 256 connections request large resources and never read; each task blocks in `write_all` and holds its connection slot indefinitely (E2.15). |
| K07 | gate | upstream.rs:59-74, 120; handler.rs:459, 518-525 (`Outgoing::encode`) | minor (adjusted from major) | CONFIRMED | `encode` copies the whole body into a new `Vec` while `request.body` stays alive, and the budget reserves one copy. | Thirty-two concurrent 16 MiB uploads against the default 512 MiB budget can hold about 1 GiB (gate decision 9). |
| K08 | store | mutation.rs:251-261; membership.rs:410-415, 766-771 (`check`, `revoke_invitation`, `cancel_member`) | major | CONFIRMED | Operation-ID replay compares actor, body digest and action, not the target. The target is in the URL path, not the body. | Revoke I1 with `operation_id` "r1", then revoke I2 with an identical body: the stored success for I1 is returned and I2 stays redeemable. The same applies to cancelling member B after A (E2.1, E2.6). |
| K09 | controller | reconcile.rs:143-181; api/members.rs:429-438; pod.rs:130-134 | minor (adjusted from major) | PLAUSIBLE | A 10 s client timeout releases the writer lock without proof that the pod server's provisioning work has stopped. | Pod server stalls mid-provision, controller times out and unlocks, a waiting backup drains the gate, the provisioning completes during archiving (E2.22). Needs a stalled pod server. |
| K10 | controller | podarchive.rs:334-337 (`extract`) | minor (adjusted from major) | CONFIRMED | After the tar ends, `io::copy` reads the rest of the stream to `sink()` with no byte or time limit. | An authenticated archive with an empty tar followed by a huge zstd zero stream passes both count checks and burns CPU. The archive is age-authenticated, which limits who can craft it (E2.24). |
| K11 | controller | restore.rs:590-611 (`remove_stale_pod_staging`, `check_pod_destination`) | minor (adjusted from major) | CONFIRMED | Cleanup runs `read_dir` and `remove_dir_all` through the destination before the symlink check rejects it. | The pod destination is a symlink to a directory holding an owner-owned `.stratum-restore-<16 hex>` directory; it is deleted before the command fails (E2.24). Needs an operator-supplied destination. |
| K12 | controller | reconcile.rs:98-148; api/members.rs:418-430 | minor | CONFIRMED | The reconciler and `repair` read the member's state, then wait for the writer lock, and do not re-read the state under it. | Cancel commits first; the queued provisioning then calls the pod server for the cancelled key and creates its pod or ACL (E2.6). |
| K13 | node-cli | export.rs:652-663 (`install`) | major | CONFIRMED | The archive is renamed, then the manifest. There is no rollback if the second step fails or the process dies between them. | With `--force`, the archive rename succeeds and the manifest rename fails: the new archive sits beside the old manifest, which hashes different bytes (E2.21). |
| K14 | node-cli | export.rs:652-658, 711-714 | minor (adjusted from major) | CONFIRMED | `check_absent` is followed later by unconditional `fs::rename`. | Two exports to the same absent name both pass the check; the second silently replaces the first, possibly mixing one archive with the other's manifest. |
| K15 | node-cli | client.rs:362-382 (`sign`, `wait_for_fresh_second`) | minor | CONFIRMED | De-duplication is process-local and no nonce tag is added. | Two processes with one key sign the same method, URL and second; the same event ID; the gate refuses the second as a replay (E2.27; the contract-changes row says the nonce will be added, so this is a gap against a stated plan). |
| K16 | controller | api/mod.rs:43-47; api/admin.rs:232-259 (`blocking`, `backup`) | minor | CONFIRMED | Dropping the handler future leaves the `spawn_blocking` worker running. | Administrator disconnects; the backup continues, publishes and records, and writes resume only when it ends. No data is wrong; the pause just lasts to the end. |
| K17 | controller | api/gate.rs:229 (`router`) | minor | PLAUSIBLE | `get(...)` also answers HEAD in axum, so `HEAD /internal/v1/directory` records a gate report. | Contract says the socket serves only `GET /internal/v1/directory`. The socket is 0600 and only the gate reaches it. Axum's HEAD behaviour is known, not read. |
| K18 | gate | handler.rs:398-410, 443-465 | minor | CONFIRMED | Size check (413) runs before authentication; the before-start rule (401) runs before the pause and budget steps. | Unsigned PUT with an oversized `Content-Length` gets 413, not 401 `WWW-Authenticate: Nostr`. A valid write dated before gate start during start-up gets 401 where step 9 would give 503. |
| K19 | node-cli | redact.rs:72-75 (`register_text_secret`) | minor | CONFIRMED | The recent-secret list holds 32 forms (two per `Authorization` header), so the 17th header evicts the first. | A node echoes an old header in a provisioning `last_error`; `wait_provisioned` prints it unredacted. The header is single-use and within ±60 s, so impact is low. |
| K20 | node-cli | private_file.rs:126-141; resume.rs:62 (`create`) | minor | PLAUSIBLE | The file is created under its final name and then written, not written to a temporary name and renamed. | A kill between `open` and `write_all` leaves an empty or partial key or resume file; the next create fails with `AlreadyExists`. Not read in full by the driver. |

Counts: 20 findings. 8 major (K01 K02 K03 K04 K05 K06 K08 K13), 12 minor. 17 CONFIRMED, 3 PLAUSIBLE (K09 K17 K20), 0 REJECTED. Blockers: none.

## Detail

**K01 (major, CONFIRMED).** `api/admin.rs` `backup` takes the writer lock, pauses, and calls `wait_drained`. That call returns the drained gate's identity, which is discarded. After it returns, `backup::create` runs and `record_backup` follows with no look at later gate reports. A gate restart during archiving is therefore invisible. Mitigation seen: a replacement gate gets `pod_writes=paused` with its first directory, so new writes stay refused; the exposed case is a write of gate A that was still in flight when A died. Fix: re-read the last report after `create` and before `record_backup`; fail with `gate_unavailable` if the boot id changed or `tainted` is set. Codex raised this twice (once in the controller review, once in the quiescence review); it is one finding.

**K02 (major, CONFIRMED).** `pod` tests `lease_current(now)` once at the top. A write then reads its body, which may take up to 300 s, and `take_permit` tests only `pod_writes`. Fix: have `take_permit` take `now` and refuse with 503 when the lease has run out.

**K03 (major, CONFIRMED).** In `install_pods`, the rename loop has rollback, but the later `remove_dir(staged)` and `sync_dir(pods)` use `?` after every entry has moved. `commit` also uses `?` on `install_pods`, so `installed_pods` is never built and the cleanup branch at line 669 onwards is skipped. Fix: collect the moved paths before the fallible tail and make the tail failure take the same rollback path.

**K04 (major, CONFIRMED).** `pod_data_dir` is `Option<PathBuf>` in the clap definition and `verify_restore_with_pods` skips the member loop on `None`. Fix: make the option required whenever the backup manifest has format 2, or read the pod archive facts from the backup and refuse when the flag is missing.

**K05 (major, CONFIRMED).** `reserve(id, created_at, now)` is called with `now` read at line 374. `reserve` purges by that `now`, so a request that was slow can re-insert an ID that others purged. Fix: re-read the clock before `reserve` and refuse if `created_at + 60 < now`. Severity stays major because E2.13 names racing duplicates; the pod server's replay check is the backstop.

**K06 (major, CONFIRMED).** `Conn::write_all` is a bare `stream.write_all`. `relay` applies `stall` only to upstream reads. Fix: wrap caller writes in a timeout equal to the body stall timeout and treat expiry as `RelayError::Caller`.

**K07 (minor, adjusted from major; CONFIRMED).** `Outgoing::encode` builds head and body into one new `Vec` while the handler keeps `request.body`, so each in-flight upload holds two copies and the budget counts one. Fix: write the head and the body as two writes, or reserve twice the length.

**K08 (major, CONFIRMED).** `mutation::check` selects by `operation_id` alone and compares actor, body digest and action. For `POST /api/v1/invitations/{invitation}/revoke` and `.../members/{pk}/cancel`, the target is in the path; the body is `{"node","operation_id"}`. Two requests with the same operation ID reuse the first response. The check should have included the target in the stored fingerprint. Driver's note: this needs the administrator to reuse an operation ID across targets; a normal client generates fresh ones, so the exposure is a client bug turning into a silent no-op. I left it major because the outcome is a success response with nothing done.

**K09 (minor, PLAUSIBLE).** The provisioning call has `PROVISION_TIMEOUT` of 10 s. On timeout the controller reports failure and drops the writer lock. Codex's claim that the pod could still be working is plausible but not shown in the code.

**K10 (minor, CONFIRMED).** The trailing `io::copy(&mut rest, &mut io::sink())` is unbounded. An archive that fails age authentication fails earlier, so only a holder of a valid recipient key can craft one. Fix: wrap `rest` in `take(limit)` and fail if data remains.

**K11 (minor, CONFIRMED).** `remove_stale_pod_staging` calls `fs::read_dir(pods)` first, which follows a symlink. `symlink_metadata` is checked only afterwards in `check_pod_destination`. Fix: check `symlink_metadata(pods)` first.

**K12 (minor, CONFIRMED).** In `pass`, the `pending` list is built before the lock is taken, and `provision_one` does not re-read. `repair` likewise reads `current` before `blocking_lock()`. `mark_provisioned` then fails with `InvalidTransition`, which `provision_one` treats as settled, so the pod call has already happened. The contract accepts a pod directory that existed before cancellation; this one is created after it.

**K13 (major, CONFIRMED).** The two `fs::rename` calls are separate. Fix: write the manifest last and make the archive name derivable from the manifest, or rename the manifest first and the archive second with a check on the pair at read time.

**K14 (minor, CONFIRMED).** `check_absent` is a check, not a reservation. Fix: use `link` or `renameat2(RENAME_NOREPLACE)` when `force` is false.

**K15 (minor, CONFIRMED).** `sign` still waits for a fresh second and uses a process-local set; it calls `sign_request` with no nonce. The contract-changes row says the client "will add" the nonce, so this is work that is stated and not done.

**K16 (minor, CONFIRMED).** `blocking` awaits a `JoinHandle`; dropping it does not stop the thread. For `backup` the effect is that a disconnected administrator still gets a recorded backup, with writes paused to the end.

**K17 (minor, PLAUSIBLE).** `Router::route(path, get(h))` also serves HEAD. A HEAD request with valid query parameters would record a gate report and return headers only.

**K18 (minor, CONFIRMED).** The 413 test is before the `Authorization` check. The before-start check is before the body budget, body read and pause test, where the contract puts it after.

**K19 (minor, CONFIRMED).** The comment above `RECENT_LIMIT` says a node can only echo a value in answer to the request that carried it. A provisioning `last_error` is stored and shown later, so that assumption fails.

**K20 (minor, PLAUSIBLE).** The sequence is create at the final path, then write. Fix: create `<name>.tmp` with `O_EXCL` and rename.

## Areas Codex reported clean

Gate: request framing and reconstruction towards both upstreams (no smuggling path found), `PodPath` character and segment validation, the forwarded-header allow-list, cookie and CORS stripping, the pause and permit lock, continuation of writes after a caller disconnects, epoch and revision replacement, the redemption counter, log exclusion of Authorization, query and body, and the 256-connection cap.

Controller: tenant authentication and operation isolation, event-ID resend, exact pod URL comparison, admin key handling, socket modes, `/readyz` fields, ordinary archive creation (symlinks and special files rejected), recipient forwarding, signed manifest coverage.

Node-core and store: signed-request verification, `PodPath`, admission claim parsing, migration atomicity, the six redemption effects in one transaction, capacity counting under concurrent writers, audit chaining.

Pod launch and CLI: the eight-variable environment, argument refusal, exec, admin key reading, join's node check and probe-before-confirm, https-without-`--connect` refusal, listing confinement, redirect refusal, tar path validation, hashes, limits, backup manifest formats 1 and 2.

## What ran

Codex was given a read-only snapshot of the repository at 9137098 (the `crates` and `docs/expectations` trees, integration `tests/` and `benches/` directories removed), plus the contract text. The tool let Codex read local files, so the source was read from that snapshot rather than pasted. The snapshot held nothing outside the repository.

| # | Scope | Result |
|---|---|---|
| 1 | stratum-gate, all files | Answered. G1 to G5 became K05, K02, K06, K07, K18. |
| 2a | controller, admission, gate socket, pod, reconcile (first attempt, whole crate) | Tool timed out at 180 s. Re-run in two parts (2a, 2b). |
| 2a | controller: api, token, listener, directory, pod, reconcile, control | Answered: C1 (same as K01), C2 (K12), C3 (K17). |
| 2b | controller: backup, podarchive, restore, fsutil, boot, server, main | Answered: R1 to R4 (K03, K10, K04, K11). Quiescence could not be assessed from these files, so a third call covered it. |
| 3 | node-core request, PodPath, admission; store migrations and queries | Answered: one finding (K08). |
| 4a | pod-launch; CLI join, token, key, private_file, redact, output, error, exit, url, origin, resume | First attempt timed out at 180 s; re-run answered: P1 (K19), P2 (K20). |
| 4b | CLI export, pod, listing, session, client, wire, gate, changes, admin, setup, main | Answered: X1 to X3 (K13, K14, K15). |
| 5 | Backup quiescence end to end (controller and gate) | Answered: Q1 (K01), Q2 (K09), Q3 (K16). |

Models: every answer came from `gpt-6-astra`. The driver was Claude (Sonnet).

## Not covered

- `stratum-e2e`, `stratum-node-config` and `stratum-signer`, and every `tests/` directory, were not sent to Codex. Inline `#[cfg(test)]` modules were in the files read.
- The real pod server (`solid-pod-rs-server`) is not in the repository, so E2.11 (the gate and the pod server reading a path the same way) is unverified.
- The deployment files (`deploy/`, Compose, Dockerfile) were not in scope, so E2.18's "no mount that contains the key", E2.28 and E2.29 are unchecked.
- Nothing was built or run. Every finding is from reading source.
- Codex reported cost per call; the eight answered calls came to about 62 US dollars in total, most of it the store and node-core call (about 20).
