# Step 3a code review (cross-vendor)

Reviewed at commit 936faf4 (HEAD of main), 4 December 2026, against the contract [step-3a.md](step-3a.md), revision 4. Reviewer: OpenAI Codex, which answered as `gpt-6-astra`, driven through the `consultant-codex` tool. The driver (a Claude session) did not review the code unprompted. It sent Codex one area at a time, then read the cited lines in the main checkout at 936faf4 for every finding that mattered most and gave each finding its own severity and verdict. The method is that of the [Step 2 code review](step-2-code-review.md).

## How to read this

Verdicts: CONFIRMED means the driver read the cited code (or test) and saw it do what the finding says. PLAUSIBLE means the driver could not settle it by reading, or did not read it; the "Checked" column says which. REJECTED means the code plainly does not do it, or does it by design. The severity is the driver's. Where it differs from Codex's, the table says "adjusted" and the detail gives the reason.

Severities: blocker means data of one tenant reaching another, deletion of the wrong data, or an authorisation bypass, by a path that needs no operator mistake. Major means a contract guarantee broken under a reachable interleaving, or a security expectation with no effective check. Minor means a narrow window, an unusual precondition, or a gap with little effect.

"Checked": **yes** means the driver read the cited code. **report** means the driver read the build report that states it. **no** means Codex's account was not read. Every major finding is marked yes or report.

Findings that only restate an entry in the contract's "Accepted limits" or "Contract changes" were excluded. Static review: the driver built and ran nothing. Codex built and ran none of the crates either; in two calls it says it ran fragments it had extracted (the profile parser functions for R37 and R38, and the migration SQL in memory in call i1). The driver did not rerun them.

**No blocker was confirmed.** Codex reported three. Two were reduced to major and one to minor (R01, R02, R20), for reasons given in the detail.

## Findings

Code findings first, then findings about tests. Within each, by severity.

| ID | Severity | Verdict | Checked | Area | File:line | Defect |
|---|---|---|---|---|---|---|
| R01 | major (adjusted from blocker) | CONFIRMED | yes | controller enforcement | directory.rs:490-502; api/gate.rs:203-237 | A suspension can be reported `enforced` by the 310 s fallback while a poll's answer, built before the suspension, is not yet recorded as sent. |
| R02 | major (adjusted from blocker) | CONFIRMED | yes | purge | poddata.rs:63-69, 98-108, 359, 374 | The mount check falls back to device number alone when `statx` gives no mount ID. A same-device bind mount inside a pod is then walked and deleted. |
| R03 | major | PLAUSIBLE | yes | archive, enforcement | api/lifecycle.rs:327, 348-352; directory.rs:236-247 | A suspension acknowledged by a replaced gate stays `enforced`, but a write that gate forwarded earlier may still be landing; the new gate's report does not cover it. |
| R04 | minor (adjusted from major) | CONFIRMED | yes | repair, lifecycle | api/members.rs:471-487; api/lifecycle.rs:95, 173 | Suspend and remove do not take the writer lock, so they can commit during repair's pod call; repair then creates pod data for a suspended or removed key. |
| R05 | minor | CONFIRMED | yes | repair | api/members.rs:473-487 | Repair calls the pod server before the operation-ID binding is checked, so a rejected operation (409) has already acted. |
| R06 | minor | PLAUSIBLE | no | reconciler | reconcile.rs:105-195 | The locked re-check ignores the queued member's generation; old-generation work can provision the new generation's pod. |
| R07 | minor (adjusted from major) | CONFIRMED | yes | store, invitations | membership.rs:475-489, 532 | `issue_invitation` checks the operation ID before the generation is known and records it without one; reuse across generations returns the old response, not 409. |
| R08 | minor | CONFIRMED | yes | store, migration | schema.rs:585 | `migrate_v2_to_v3` writes `DB_SCHEMA_VERSION`, not the literal 3 the contract asks for. |
| R09 | minor | PLAUSIBLE | no | store, audit | audit.rs:421-430 | Pre-Step-3a audit entries are decoded without a generation, so a reader gets none where the contract says "read as generation 1". |
| R10 | minor | PLAUSIBLE | no | store, re-admission | membership.rs:733, 749; api/tenant.rs:200 | The `pod_data` absence test is taken before the transaction and trusted inside it; a pod server finishing an abandoned provisioning in between leaves data under a re-admitted key. |
| R11 | minor | CONFIRMED | yes | gate, reads | directory.rs:447-460; handler.rs:540, 613 | A signed read (no permit) is authorised under the lock, then forwarded by a spawned task with no second look; a revision landing in between does not stop it. |
| R12 | minor | CONFIRMED | yes | gate, profile | handler.rs:410, 436, 706 | The unsigned profile read judges the owner against the directory snapshot taken at the start of `handle`, not the one held when it dispatches. |
| R13 | minor (adjusted from major) | CONFIRMED | yes | gate, lease | handler.rs:540-543; directory.rs:439-445 | The clock is read before `take_permit` takes its lock; a wait on the lock can carry the reading past lease expiry. |
| R14 | minor | CONFIRMED | yes | gate, wire | handler.rs:98-106 | The 503 for an expired lease has wire code `gate_unavailable`; `lease_expired` is only the log decision. The contract says "503 `lease_expired`" and the e2e report says the wire code is `lease_expired`. |
| R15 | minor (adjusted from major) | CONFIRMED | yes | gate, profile | handler.rs:716-722, 262, 304 | An upstream refusal inside `fetch_profile` returns early: the profile slot is freed and the 404 is written outside the 10 s deadline. |
| R16 | minor | CONFIRMED | yes | gate, profile | handler.rs:215-226, 304-308 | Refusals always carry the JSON body, including for `HEAD`. |
| R17 | minor | CONFIRMED | yes | controller, show | api/lifecycle.rs:224-229; directory.rs:474-481 | `member show` reads the member, drops the lock, then computes enforcement; a resume in between makes the ended suspension report `enforced` (listing missing, falls back to revision 1). |
| R18 | minor | CONFIRMED | yes | controller, gate tracking | directory.rs:244-247 | Only 16 replaced gate IDs are kept; the 17th takeover lets the oldest return and take over. The contract says the replaced identifier is refused "from then on". |
| R19 | minor | PLAUSIBLE | no | controller, gate tracking | api/gate.rs:229-237; directory.rs:315-322 | `answered` records the answer before the bytes go out; a failed delivery postpones the fallback, and a takeover can precede delivery. Does not break the 310 s bound. |
| R20 | minor (adjusted from blocker) | CONFIRMED | yes | controller, restart | directory.rs:383-409 | A restart empties the replaced-gate set, so a surviving replaced gate is admitted again and its old lease is forgotten. Needs two live gate processes, an operator error the contract names. |
| R21 | minor (adjusted from major) | CONFIRMED | yes | purge, pod data | poddata.rs:40-46, 156-160 | The pod-data selector is by name only, so `pods/<pk>.x/` as a directory is archived, measured and deleted recursively; the contract names regular files only. |
| R22 | minor (adjusted from major) | CONFIRMED | yes | purge, lock | statelock.rs:48-58, 63-71 | The lock file is named from the state directory's last component, so two spellings of one directory (a symlink) take different locks. |
| R23 | minor | PLAUSIBLE | yes | purge, depth | poddata.rs:348-383 | Deletion recurses holding one open descriptor per level; a tree deeper than the descriptor limit fails on every retry. Whether a tenant can build that depth depends on the pod server's path limits, which are not in the repository. |
| R24 | minor | CONFIRMED | yes | purge, output | main.rs:205-207, 340 | `out` discards write errors, so purge deletes even when its "rests on" line was never written. |
| R25 | minor (adjusted from major) | CONFIRMED | yes | quota | poddata.rs:244-251 | The measuring walk never calls `same_mount`, so a mount inside a pod is counted. |
| R26 | minor (adjusted from major) | CONFIRMED | yes | quota, store | lifecycle.rs:887 | `to_sql_int` refuses a size of 2^63 or more, so such a measurement records nothing. Unreachable on any real filesystem. |
| R27 | minor | CONFIRMED | yes | quota | quota.rs:80-82, 86-91 | Immediate-measurement requests are drained in a loop with no bound; repeated repairs can keep other pods from being measured. |
| R28 | minor | PLAUSIBLE | no | quota | poddata.rs:234; quota.rs:152 | A walk that ends just after shutdown was asked for can still be recorded. |
| R29 | minor | CONFIRMED | yes | archive | podarchive.rs:420-426 | A directory entry's payload is neither refused nor charged to the byte budget. Needs a node-signed archive. |
| R30 | minor | CONFIRMED | yes | archive | archive.rs:163-193 | The final gate check runs before hashing, signing and rename; backup checks immediately before publishing. |
| R31 | minor | PLAUSIBLE | no | archive | archive.rs:165-177; podarchive.rs (limits) | Creation has no ciphertext size limit matching verification's 4 TiB, so a larger archive is recorded and then fails `verify-archive`. |
| R32 | minor | PLAUSIBLE | no | controller, admin | api/lifecycle.rs:308-313; mutation.rs:310-318 | An archive resend under a new event answers from the read-only lookup and does not record the new event, so a later exact resend of that event is 401. |
| R33 | minor | CONFIRMED | yes | client | lifecycle.rs:221-231 | `suspend --wait` skips the current-state read when a stored answer says `enforced`; a retry after a resume reports enforcement for a member who is active. |
| R34 | minor | PLAUSIBLE | no | client | lifecycle.rs:586-604; client.rs:21 | The `--wait` loop does not bound its own `GET` by the remaining time. |
| R35 | minor | CONFIRMED | yes | client | lifecycle.rs:463-468 | `remove` refuses an answer that cites an archive when the request waived one, but not the reverse: a `waived` answer to a request that required an archive is accepted. |
| R36 | minor | REJECTED | yes | e2e test E3a.15 | e2e/profile.rs:467-530 | Codex's gate-test call said no end-to-end check has a suspended member. The e2e test suspends one member with a card and one admitted `provisioned` with none, reads the card unsigned (GET and HEAD, and through `profile show`), and checks every other unsigned and signed request is refused. It covers both cases the contract names. |
| R37 | minor (adjusted from major) | CONFIRMED | yes | core, profile parser | profile.rs:381 | A `#` comment ends only at LF; Turtle ends it at CR too. `# x\r@base <other> .` hides a base directive and `card_names_owner` accepts the card. |
| R38 | minor (adjusted from major) | CONFIRMED | yes | core, profile parser | profile.rs:285-347 | `<#me> ; owl:sameAs <OWNER> .` (no first predicate) and a final statement with no `.` are accepted as naming the owner. |
| R39 | minor | REJECTED | yes | controller | api/context.rs:105-125 | Exact event replay returns the stored answer from an earlier generation. This is the specified resend behaviour for the same signed event; a fresh event with the same operation ID is the 409 case, and that does conflict. |
| R40 | major | CONFIRMED | yes | e2e test E3a.5 | e2e/suspension.rs:92-109; support/stack.rs:370 | The recorder sits on the gate's upstream only. The controller is given the pod server's port directly, so "nothing reached the pod server during the suspension" cannot see a controller request. |
| R41 | major | CONFIRMED | report | e2e tests E3a.17, E3a.20 | e2e/removal.rs:323; e2e-build.md "not covered" | No unredeemed invitation exists when the member is removed, and no old-generation invitation is replayed after re-admission. |
| R42 | major | CONFIRMED | yes | controller tests E3a.18 | e3a_purge.rs:250-264, 317, 382 | The nested-mount test is `#[ignore]`d (needs `unshare -rm`); the kill-point test stops through a hook rather than killing; R02's fallback has no test. |
| R43 | major | CONFIRMED | yes | controller tests E3a.2 | e3a_lifecycle.rs:173-205, 232-249, 255-263; common.rs:638-649 | `park()` waits 300 ms and assumes the poll is parked; the "crash" is `node.stop()`, a graceful shutdown. If the poll thread starts late it arrives after the clock move and the delayed-answer test still passes. |
| R44 | major | CONFIRMED | yes | controller tests E3a.16 | e3a_archive.rs:79-94; common.rs:936-939 | The "write held across the pause" is `GateSim` setting `drained` once 400 ms have passed since the pause; no tenant write exists. The test shows the archive waits for a scripted report, not that it waits for a write. |
| R45 | major | CONFIRMED | yes | controller tests E3a.16 | e3a_archive.rs:375-400 | The flipped-byte and truncated cases change the ciphertext and leave the signed manifest alone, so the hash check fires first (the test accepts `Content` or `HashMismatch`). None of the cases read isolates stream completion, extraction limits or wrong counts under a valid signature and hash. |
| R46 | major | CONFIRMED | report | host trials E3a.22, E3a.28 | e2e-build.md "Unfinished" | Not run. The contract's checks need the target host. Acknowledged in the report; listed because the expectation has no check yet. |
| R47 | minor | CONFIRMED | yes | gate tests E3a.6, E3a.21 | gate/common.rs:685; suspension.rs:304, 409 | The mid-upload cases wait 250 ms on a timer, not on the gate entering body read. The B-to-A case does not assert the after-body decision. |
| R48 | minor | PLAUSIBLE | no | gate tests E3a.14 | gate/profile.rs:338, 356, 587; common.rs:664 | The 10 s bound is tested with a 500 ms override; slot recovery after a timeout is not tested against 32 held reads; `send_raw` hides read errors. |
| R49 | minor | PLAUSIBLE | no | gate tests E3a.12 | gate/profile.rs:64, 120, 221 | The owner-state and refusal matrices run for `GET` only. |
| R50 | minor | PLAUSIBLE | no | controller tests E3a.20, E3a.25 | e3a_purge.rs:503-527; e3a.rs:199 | The generation-reuse 409 is asserted against a different member, so it can pass on the member binding alone; the empty-pod check accepts an unreadable directory. |
| R51 | minor | PLAUSIBLE | no | controller tests E3a.8, E3a.9 | e3a_restore.rs:48-190 | The restore fixtures check bytes and state but send no signed access through a gate; "printed" is a returned struct, not command output. |
| R52 | minor | PLAUSIBLE | no | controller tests E3a.19, E3a.21 | e3a_purge.rs:108; e3a_quota.rs:148-227 | "Data intact after the grace" compares top-level names only; the failed-walk case sleeps and cannot show a walk failed. |
| R53 | minor | PLAUSIBLE | no | store tests E3a.1, E3a.23 | lifecycle.rs:1347-1369; migration_v3.rs:283, 385 | The audit test checks only that a generation key exists; the rollback test compares schema and audit, not member data; refusal was shown against the old library, not the Step 2 binary (foundation-build.md). |
| R54 | minor | PLAUSIBLE | no | client tests E3a.25, E3a.11 | cli/tests/lifecycle.rs:407-488; profile.rs:427-437 | Replay and conflict answers come from a fake node; the lost-race test checks no ACL, not that the competing card survives. |
| R55 | minor | PLAUSIBLE | no | e2e tests E3a.7, E3a.21 | e2e/suspension.rs:329-359; quota.rs:33 | After resume of a `provisioned` owner nobody else's access is checked; quota is checked only after the flag is already set. |
| R56 | minor | PLAUSIBLE | report | release E3a.27 | foundation-build.md, cli-build.md | Warning-free `cargo doc` and passing doctests are reported; that every new public item has an example is not shown. |

Counts: 56 findings. Blockers 0. Major 10 (R01 R02 R03 R40 R41 R42 R43 R44 R45 R46), minor 46. CONFIRMED 35, PLAUSIBLE 19, REJECTED 2 (R36 R39). Of the ten majors, three are code (R01 R02 R03) and seven are tests with no effective check.

## Detail: code findings

**R01 (major, CONFIRMED, checked).** `visit.answered` runs after `answer` has read the member list (api/gate.rs:229-237), and it is `answered` that moves `last_answer` forward. `decide` (directory.rs:490-502) reports `Enforced` once 310 s have passed since the later of start and `last_answer`. Failing scenario: the gate has been away for over 310 s. It reconnects; poll P is admitted and `answer` snapshots members with X active. Before P calls `answered`, X is suspended. `enforcement_of_new` finds no answer in 310 s and returns `enforced`, so `suspend` reports it and `archive` is allowed. P then records its answer and sends the active-X directory, which gives the gate a fresh 300 s lease. The gate polls again with the old revision and gets the suspension at once, so the exposure is about one round trip, not 300 s. That is why this is major, not a blocker. Codex called it a blocker. Fix: record the answer as pending when the snapshot is taken (`last_answer` set before the members are read), or take the `reserve()` lock across snapshot and `answered`.

**R02 (major, CONFIRMED, checked).** `Meta::same_mount` returns true when either mount ID is missing and the device numbers match (poddata.rs:63-69). `meta_at` sets `mount: None` when `statx` fails with `NOSYS` or `PERM` (98-108), and also when the kernel does not report `STATX_MNT_ID`. `remove_entry` checks only `same_mount` (359, 374); the inode check at 374 cannot tell a bind mount from the directory it shadows. Failing scenario: the operator bind-mounts another tenant's `pods/<pk2>` over `pods/<pk>/x` on the same filesystem, on a host where `statx` is refused by the seccomp profile. Purge of `<pk>` walks into the mount and deletes `<pk2>`'s files, then fails at the mount point. A tenant cannot make a mount, so this needs an operator-made bind mount; the `statx` refusal is realistic, since the code handles `EPERM` because container seccomp profiles can refuse it. Codex called it a blocker; I put it at major because of the mount precondition. The ignored mount test (R42) would not catch it either, since it needs `statx` to work. Fix: when either mount ID is missing, refuse (fail closed) instead of accepting device equality; or use `openat2` with `RESOLVE_NO_XDEV` for each descent.

**R03 (major, PLAUSIBLE, checked).** Codex raised this in three calls (lifecycle, enforcement, archive). The module text at directory.rs:58-60 says a suspension acknowledged before a takeover "stays `enforced`", and the contract says archive "is not affected" by the takeover limit because it requires `enforced`. `enforced` says the gate admits no new request. It does not say a write forwarded earlier has ended (contract, "What `enforced` does and does not mean"). Scenario: gate A forwards a write to B's pod, then acknowledges B's suspension; A is replaced by gate C. C's taint window is 60 s from its start (`TAINT_SECS`). Archive takes C's drained and untainted report (`still_drained`, directory.rs:608-622) and reads B's data while A's write is still being handled by the pod server. The contract itself says the 60 s upstream deadline "does not stop the pod server's work", so a long write can outlive the taint window. It needs a gate restart plus a long write in a narrow period, and I could not show the write outliving 60 s from the code, so PLAUSIBLE. Fix: keep the predecessor's drained and taint obligation until it is discharged, or refuse archive for a suspension whose acknowledging gate is not the tracked one.

**R04 (minor, CONFIRMED, checked).** `repair` re-reads the member under the writer lock (api/members.rs:471-472), then makes the pod call (473). `suspend` takes the core and directory locks only (api/lifecycle.rs:95-107), and `remove` likewise, so neither waits for the writer lock. Scenario: repair passes the re-read for an active member; the call takes up to the 10 s provisioning timeout; meanwhile B is suspended, archived-or-waived and removed. The pod call creates the root container and ACL for a removed key; `repair_member` then fails with `InvalidTransition` and the pod data stays. Re-admission is then 409 `pod_data_present` until a purge. Step 2's K12 was rated minor for the same shape. Fix: take the writer lock in `suspend`, `resume` and `remove` before the core lock, or re-check state after the call and undo.

**R05 (minor, CONFIRMED, checked).** Order in `repair`: stored response by event ID (`member_mutation`), state check, pod call (473), then `repair_member` (486), which is where the operation-ID binding is checked. A freshly signed request reusing an operation ID bound to another member, action or generation provisions first and returns 409 after. Fix: call the read-only `member_operation_response` under the writer lock before the pod call, as `archive` does.

**R06 (minor, PLAUSIBLE, not read).** `reconcile.rs` carries the pending operation ID but not the generation. Codex's scenario is cancel, re-invite and redeem while a pass is queued. The pod call uses the old pending work; `mark_provisioned` rejects it as `WrongOperation`, but the pod exists. Fix: carry the generation in `Pending` and compare under the lock.

**R07 (minor, CONFIRMED, checked).** `issue_invitation` calls `mutation::check(&tx, mutation, INVITATION_ISSUED)` (membership.rs:475) before it works out the generation (489) and `mutation::record` (532) stores no generation. The body digest covers the subject, so member binding is there; generation binding is not. Scenario: issue with operation ID X for key K, redeem, remove, purge; issue again with X and the same body: the first invitation's response comes back instead of 409 (E3a.20). The returned invitation is spent, so no access is gained. Codex called it major; the effect is a wrong answer to the administrator, so minor.

**R08 (minor, CONFIRMED, checked).** Contract, "Store": "Each migration step writes its own literal version number." schema.rs:585 passes the constant `DB_SCHEMA_VERSION`. Correct today; wrong the day the constant moves to 4. Fix: pass the literal 3.

**R09 (minor, PLAUSIBLE, not read beyond line 421).** `decode_record` copies `detail` as it is. The contract says earlier entries "are read as generation 1 and are not rewritten". Whether a reader elsewhere supplies the default was not looked for. Fix: supply 1 in the decoded view when absent, and assert it in the byte-preservation test.

**R10 (minor, PLAUSIBLE).** Codex's path: provisioning times out locally and the pod server finishes it later; the key is cancelled, invited and redeemed with the filesystem check seeing nothing at the time, then the late completion creates data. The controller samples the filesystem (api/tenant.rs:200) before the transaction and `readmit` trusts it (membership.rs:733). Not reproduced; needs a stalled pod server (as K09 in Step 2). Fix: do not re-admit a key whose last provisioning has an unresolved outcome.

**R11 (minor, CONFIRMED, checked).** For a `Read`, `take_permit` re-checks under the lock and returns `None` (directory.rs:447-448); the exchange then runs in a spawned task (handler.rs:613) with no further look at the directory. A revision applied between the lock release and the connect does not stop the read. The contract allows a read "already forwarded" to complete, so the question is only whether "forwarded" starts at the lock or at the send; any design that checks then sends has this window. Codex called it major. Fix, if wanted: none cheap; say in the contract that the check, not the send, is the boundary.

**R12 (minor, CONFIRMED, checked).** `handle` clones the directory at 410; `pod` tests the lease against the current state at 436; `profile` then tests `serves_profile` on the older snapshot (706). The gap is the time between those lines (microseconds). Same class as R11.

**R13 (minor, CONFIRMED, checked).** `take_permit(shared.clock.monotonic(), ends)` evaluates the clock before the call locks (handler.rs:540-543, directory.rs:439-445). Only contention on the state mutex can carry the reading past the deadline, and the lock is held briefly. Step 2's K02 fix put the test in `take_permit`; this is the remainder. Fix: read the clock inside `take_permit`, after the lock.

**R14 (minor, CONFIRMED, checked).** `Refusal::lease_expired` is `unavailable(...)`, which sets code `gate_unavailable` (handler.rs:98-106). The Step 2 fix report says the same: "503 `gate_unavailable`, log decision `lease_expired`". The contract's "503 `lease_expired`" (E3a.3, Gate decisions) reads as a wire code; the e2e report (line 58) says the wire carries `lease_expired`, which it does not. Either the contract wording or the code is wrong; the code agrees with Step 2. Fix: change the contract to name the decision label, and correct the e2e report.

**R15 (minor, CONFIRMED, checked).** `profile()` binds `_slot`, runs `fetch_profile` under `timeout_at(deadline)`, and on `fetched?` (722) returns the refusal to `serve_connection`, which writes it in `finish` (262, 304) under the per-write stall timeout, after `_slot` was dropped. A reader that never reads its 404 holds a connection beyond 10 s and no profile slot. The 256-connection cap still bounds it. Fix: write refusals inside `profile()` under the same deadline, or hold the slot in the caller.

**R16 (minor, CONFIRMED, checked).** `Refusal::encode` always appends the JSON body (225), with `Connection: close`. For `HEAD` the 404 then has a body. Fix: pass the method and drop the body, keeping the length.

**R17 (minor, CONFIRMED, checked).** `show` drops the core lock (229) before `member_view` computes enforcement. `enforcement` looks the suspension up in `listed` and, when the entry is gone, uses revision 1 (directory.rs:476-480), which any gate has acknowledged. Scenario: show reads an enforcing suspension, a resume removes the listing, the gate polls; show reports `enforced` for a suspension that ended. It is a read-only report. Fix: compute enforcement while holding the lock, and treat a missing listing for a current suspension as `enforcing`.

**R18 (minor, CONFIRMED, checked).** `REPLACED_GATES_REMEMBERED` is 16 (directory.rs:97) and the module text says an identifier that falls out "is treated as new". The contract says the replaced identifier is "refused from then on". The controller build report records the bound as a deliberate choice, but the contract does not list it as a limit. Fix: add it to Accepted limits, or keep tombstones for the epoch.

**R19 (minor, PLAUSIBLE, not read).** Codex: `answered` is called at api/gate.rs:231 before axum writes the response. A failed write leaves `last_answer` moved on, which delays the fallback and so errs safe; and a takeover between `answered` and the write can still deliver an answer to the replaced gate. Codex itself says this does not break the 310 s bound because the lease starts at the poll.

**R20 (minor, CONFIRMED, checked).** `Directory::new` starts with an empty replaced set, `floor` and `replaced_answer` (383-409). Codex's scenario: A holds a lease; B takes over; the suspension is acknowledged by B; the controller restarts; B acknowledges in the new epoch before A's lease ends, and the suspension is `enforced` while A still admits. It needs A to be alive after B took over, which the contract treats as an operator error ("A second live gate would need an operator error"). The same fact also means a surviving A is simply admitted by the restarted controller. Codex called it a blocker; with the contract's one-gate assumption it is not. Fix, if the assumption should not carry weight: after a start, accept polls but do not count acknowledgements until 310 s have passed.

**R21 (minor, CONFIRMED, checked).** `is_pod_entry` and `entries_in` select by name (poddata.rs:40-46, 156-160) and `remove_entry` recurses into any directory. The contract (Removal bullet 2) lists regular files `<pk>.<suffix>` and the directory `<pk>`. A directory named `<pk>.x` is therefore archived, measured and deleted. Another tenant's data is not reachable this way (the name starts with 64 hex characters and a dot). The build report treats the wider net as fail-closed for presence; for deletion it widens what is destroyed. Fix: type-filter the selector, and refuse on other types.

**R22 (minor, CONFIRMED, checked).** `lock_path` is `.<name>.lock` beside the state directory (statelock.rs:48-58) and `acquire` opens it with `O_NOFOLLOW` (68), which protects the lock file, not the state path. `state` and a symlink `alias` to it take different locks. Compose passes one fixed path, so this needs a hand-run command. Fix: lock a file inside the opened state directory, or lock the resolved path.

**R23 (minor, PLAUSIBLE, checked).** `remove_entry` holds one descriptor per level (poddata.rs:365-380). The measuring walk does too. A chain deeper than `RLIMIT_NOFILE` makes both fail with `EMFILE` on every run. Whether the pod server lets a tenant build such a chain is not in the repository (the gate's `PodPath` limits were not read for this). Fix: delete iteratively, reopening from a retained ancestor.

**R24 (minor, CONFIRMED, checked).** `fn out(line) { let _ = writeln!(...) }` (main.rs:205-207). Purge prints "rests on <archive or waiver>" (340) and then deletes. If stdout is closed the data is deleted with no record on the console. The audit entry still records the basis. Fix: make `out` fallible before `finish`.

**R25 (minor, CONFIRMED, checked).** `measure` calls `meta_at` and `open_dir_at` but never `same_mount` (poddata.rs:244-251). A mount inside a pod is charged to the tenant, and an ancestor bind can make the walk loop until descriptors run out. Fix: apply the same mount check as deletion.

**R26 (minor, CONFIRMED, checked).** `to_sql_int(measurement.pod_bytes)` (store lifecycle.rs:887) refuses 2^63 or more. No real filesystem reaches that. Listed for completeness.

**R27 (minor, CONFIRMED, checked).** The `while let Some(did) = pods.measurer.take()` loops (quota.rs:80, 86) run until the queue is empty, and `request` can refill it. Only repeated administrator `repair` calls (or provisioning bursts) feed it. Fix: bound the number per turn.

**R28 (minor, PLAUSIBLE).** Walks with fewer than 256 steps never consult `stop` (poddata.rs:234), and `record` has no check. A result recorded during shutdown is still true when it was taken. Low effect.

**R29 (minor, CONFIRMED, checked).** In `extract`, the directory branch (420-423) does not read `header().size()`, so the tar iterator skips any payload without it counting toward `expected.bytes`. A signed archive could carry a large compressible payload in a directory entry. Only the node's signer can produce a valid manifest, so the attacker needs the node key. Fix: refuse a directory entry with a non-zero size, and bound the decoded stream.

**R30 (minor, CONFIRMED, checked).** `archive.rs` calls `still_quiet` at 163, then hashes (165), signs (185), writes (189), syncs (191) and renames (193). Backup checks just before it publishes. A gate change in that interval is not caught. Fix: move the check to just before the rename.

**R31 (minor, PLAUSIBLE, not read).** Verification refuses ciphertext over 4 TiB; creation has no such limit. An archive that large cannot be verified, yet it would be recorded and would satisfy `archive_required`. Fix: share the constant.

**R32 (minor, PLAUSIBLE, not read).** `archive` looks up the stored response read-only (api/lifecycle.rs:308), so a re-signed resend is answered but its event ID is not stored. After the freshness window the exact resend is 401. Other lifecycle routes record the alias through `mutation::check`.

**R33 (minor, CONFIRMED, checked).** `if enforcement != Enforced` (lifecycle.rs:222) uses the answer to the POST, which is the stored response on a retry. Retrying an old operation ID with `--wait` after a resume prints enforcement and exits 0 for an active member. Fix: with `--wait`, always read current state first.

**R34 (minor, PLAUSIBLE, not read).** The loop's `GET` uses the client's 30 s timeout, so `--wait=1` can run for 30 s and return exit 2 where the documentation says exit 8.

**R35 (minor, CONFIRMED, checked).** Line 463 refuses only when the request waived the archive and the answer is not `waived`. A controller answer of `waived` to a request that required an archive passes, and the client prints it as a recorded waiver. The controller does not do this today; it is a client validation gap. Fix: reject `Waived` when `require_archive` is true.

**R37 and R38 (minor, CONFIRMED, checked).** `tokenize` ends a `#` comment at `\n` only (profile.rs:381). Turtle ends it at CR or LF. Input `# c\r@base <https://other.example/card> .\n<#me> <http://www.w3.org/2002/07/owl#sameAs> <OWNER> .` hides the `@base` line inside the comment, so the subject resolves to another document, yet `card_names_owner` returns true. Separately, the statement loop splits on `.` and `states_same_as` ignores an empty first predicate (`pair.split_first` on `[Semicolon, ...]` yields the next pair), so `<#me> ; owl:sameAs <OWNER> .` is accepted although it is not Turtle. Effect: `profile init` leaves such a card alone and writes the public ACL beside it. The card is in the owner's own pod, so another party can plant it only with write access the owner gave. Codex called these major; they affect the owner's own document. Fix: end comments at CR, and refuse any statement that does not parse as a complete predicate-object list.

**R39 (REJECTED).** `authenticate_mutation` returns the stored response for an exact event replay after `authorise` (context.rs:113-116). That is what the contract means by "a resend returns the stored response". Reusing an operation ID in a fresh event does conflict on generation (the member-operation check, which Codex found sound).

## Detail: tests

**R40 (major, CONFIRMED, checked).** `e3a_5_suspension_needs_no_member_key_and_sends_nothing_to_the_pod_server` asserts that the recorder's byte count is unchanged across `stack.suspend` (suspension.rs:92-109). `start_controller` passes `--pod-upstream 127.0.0.1:<pod_port>` (stack.rs:370), the pod server itself; only the gate is pointed at the recorder. A controller request to the pod server during suspension would pass, and so would a changed ACL unless the data hash catches it. The hash is checked, which covers writes but not reads. Fix: put a recording proxy in front of the controller's upstream as well, show with a positive control that it sees a provisioning call, then assert zero.

**R41 (major, CONFIRMED, report).** The e2e report lists invitation revocation on remove, and an old invitation after re-admission, as not covered. `removal.rs:323` creates no outstanding invitation. Fix: issue an invitation while the member is suspended, remove, assert it fails to redeem, then re-admit and retry it.

**R42 (major, CONFIRMED, checked in part).** `e3a_18_a_nested_mount_is_not_crossed` is `#[ignore]` (e3a_purge.rs:382) and needs an unprivileged mount namespace; the build notes say it was not run. The kill-point test (250) returns from a hook at five stages: it checks resumption, not a real kill, and checks only the pod directory for `Removed`. A swap after the final inode check is not exercised. R02 is exactly what this gap hides. Fix: run the mount test on the host; add a case with `statx` refused (or the fallback forced); kill a subprocess at each boundary.

**R43 (major, CONFIRMED, checked).** Scenario: the poll thread is slow to start. `node.clock.advance(400)` and the suspension happen first; the late poll (applied revision older than current) is answered at once with the suspension's revision, `last_answer` is the advanced clock, and the 309 s / 310 s assertions pass without a parked poll ever existing. The restart test stops the node through `shutdown`, so "crash after commit" is not exercised. Fix: have the controller signal when a poll parks (a counter the test waits on); kill a subprocess after the commit barrier; keep the takeover-before-suspension case in an integration test.

**R44 (major, CONFIRMED, checked).** A broken drain wait in `archive` that returned as soon as the gate said `drained` would still take 400 ms, because `GateSim` withholds `drained` for that long. Nothing holds a tenant write. Fix: start a real write through the gate stand-in, take its permit, show the archive stays unfinished while it is held, release it, show the archive then completes and later writes resume.

**R45 (major, CONFIRMED, checked for the first two cases).** A verifier that checked the hash and skipped the authenticated-stream check, the extraction limits or the counts would pass all of them, because the hash fails first. Fix: for each of those checks, build an archive with a correct hash and a freshly signed manifest around a malformed stream, an over-limit stream and wrong entry and byte counts, and require the specific error.

**R46 (major, CONFIRMED, report).** E3a.22 and E3a.28 are host trials; the e2e report lists them as not done. No test stands in for them. Fix: run both on the target host and record the evidence.

**R47 to R56 (minor).** One line each: the failing scenario, then the test that settles it. R47 is checked (the 250 ms sleep is at gate/common.rs:685, and the helper's own comment shows the authors know the risk); the rest are Codex's reading of the cited lines.

- R47. A PUT's head is processed after the directory update on a slow runner, so the 507 or 403 comes from the first check and the after-body path is never run; the B-to-A case does not assert `suspended_after_body`. Settle: wait for the gate to log body-read entry, publish the revision, then release the tail, in all three directions.
- R48. A default `profile` timeout of 3 s instead of 10 s still passes, since only a 500 ms override is run; a leaked slot after a timeout leaves 31 and one request still succeeds. Settle: default options with a controlled clock; after a timeout, hold 32 reads and refuse the 33rd.
- R49. A `HEAD`-only regression in the owner-state or refusal matrix passes. Settle: run both matrices for `GET` and `HEAD`.
- R50. The generation-reuse 409 is raised for another member, so a missing generation binding still passes; an unreadable pod directory counts as empty. Settle: reuse the operation, member and body across generations; assert the directory is readable.
- R51. A restored suspended member whose access is wrong through the gate passes; `restore` command output is never read. Settle: signed access through a gate for each state, and assertions on both commands' output.
- R52. Deleting nested files of a surviving pod passes the "intact after grace" check; a walk that never failed passes the failed-walk case. Settle: hash the whole pod before and after; inject an observable walk failure.
- R53. A migration that leaves schema and audit intact but alters member rows passes the rollback test; the audit test needs only a `generation` key. Settle: compare every table after each injected fault; assert actor, target, generation and operation for each act; run the Step 2 binary against an upgraded fixture.
- R54. A fake node's canned replay and 409 answers pass whatever the real routes do; the 412 test checks no ACL but not that the competing card survives. Settle: table-test each route against the real controller; assert the competing bytes remain.
- R55. After resume of a `provisioned` owner no other member's access is checked; the quota test sets the flag before any upload begins, so the after-body quota check is untested end to end. Settle: grant a third member access before suspension and read after resume; hold an upload while the flag lands.
- R56. A new public item without an example passes if the rest build. Settle: list the items new since 0.1.0-alpha.2 and map each to a compiling example.

Codex test findings that are folded into rows rather than listed: the e2e purge refusal checks (names only, no check of `purge.begun` and `purge.done` entries) into R42; the e2e empty-pod and new-profile check being partial into R41; the e2e E3a.14 and E3a.16 resource and concurrency gaps into R46's missing-check family, they are stated in the e2e report as not covered; the gate slot-recovery point into R48.

R36 is the one test finding rejected. Codex's gate-test call said E3a.15's end-to-end check had no suspended member; its e2e call lists the test as covered. The first call looked only at the gate's tests.

## Settled-question tests

The build reports list contract questions the engineers settled. The review tested these and found:

- Gate report, settlement 3 (reads and the permit): holds as the contract words it, with the window in R11.
- Gate report, settlement 10 (the profile deadline covers successful responses): narrower than the contract, R15.
- Controller report, "archive is covered because it requires `enforced`": not shown to hold across a takeover, R03.
- Controller report, 16 remembered replaced gates: not in the contract's limits, R18.
- Controller report, a name-only pod-data selector as fail-closed: right for presence, wider than the contract for deletion, R21.
- Foundation report, Step 2 refusal shown against the old library: not the binary, R53.
- CLI and e2e reports on the wire code of an expired lease: disagree with the code, R14.

## Areas Codex reported clean

Gate: write-path re-check under the permit lock and its precedence (lease, suspended or unknown ends, other membership refusals, quota, pause, low space); quota refusal before the body is reserved; unknown member states refused one at a time; lease origin at the sending of the poll and its 300 s cap; monotonic time; one deadline over a poll's head and body; failed or malformed answers not renewing the lease; duplicate keys, bad hex and wrong types in the directory; lower revisions within an epoch; exact-target matching of the profile route; empty or malformed `Authorization` selecting signed processing; request framing (Transfer-Encoding, Expect, Upgrade, duplicate headers, absolute-form targets, positive `Content-Length` on `GET`); the fixed upstream request; the seven-field response allow-list and the 64 KiB bound under all three framings; identical 404s for private, missing, oversize and non-member; no upstream connection reuse; the 256-connection cap.

Controller: authentication of all five lifecycle routes; the suspended check before the stored response on `redeem` and `confirm`, including stale signatures; operation-ID binding of fresh events to actor, action, member, generation and body; remembered-state resume; archive claim scoped to generation and suspension number and cleared by resume; waiver audit; invitation revocation; fixed grace with the 120 s floor; purge refusals (state, grace, audit clock) and the single transaction for `purge.begun` and `purge.done`; archive exclusion with backup; prefix-neighbour exclusion in the pod-data selector; manifest fields and its own signing purpose; restore preserving every membership field and printing every member; Compose `purge` (profile-gated, no network, volumes as the contract says, controller's pod mount read-only, no new mount holding the key).

Store: transactional rebuild, primary key, unique indexes and foreign key kept; rollback paths; audit bytes preserved; slot counting from one `holds_slot()`; capacity under an immediate transaction; remembered state and suspension numbering; invitation generation checks.

Client: probe, card and ACL, then confirm; interrupted-join rerun; create-only writes with re-read after 412; `https` without `--connect` refused; redirects refused; origin and notice-hash checks; fresh operation IDs for new attempts and identical bytes on resend; error-code exit mapping; the grants notice on `remove`; redaction of signed headers.

## What ran

Codex was given a snapshot of 936faf4 made with `git archive` into a scratch directory outside the repository (the `crates` and `deploy` trees, the contract, and the six Step 3a build reports). No worktree was made. The snapshot was removed afterwards. Codex's working directory was not the snapshot, so each prompt named a home-relative path to it, told Codex to read nothing outside it and not to repeat any absolute path. No host names, addresses, user names or e-mail addresses were sent. The "ontology" option was off. `producer_family` was `claude` on every call.

| # | Scope | Result |
|---|---|---|
| 0 | Two probes: could Codex see the snapshot | First (no path) could not; second (home-relative path) could. About 0.91 USD. |
| a | Gate: decision order, post-body re-check, races | Answered: 3 findings (R11, R12, R14). 3.96 USD. |
| b | Gate: the unsigned profile route | Answered: 2 findings (R15, R16). 5.52 USD. |
| c | Gate: lease, unknown states, directory parsing | Answered: 1 finding (R13). 5.34 USD. |
| d | Controller: lifecycle routes, operation IDs, errors | Answered after about 126 s (it moved to the background at 120 s and completed): 4 findings (R03, R05, R32, and R39 rejected). 8.57 USD. |
| e | Controller: directory, takeover, enforcement | Answered after about 149 s: 6 findings (R01, R03, R17, R19, R18, R20). 5.45 USD. |
| f | Controller: archive | Answered after about 147 s: 5 findings (R03, R29, R31, R30, R21). 8.04 USD. |
| g | Controller: purge and the pod-data definition | Answered: 5 findings (R02, R22, R23, R21, R24). 3.19 USD. |
| h | Controller: quota measurer | Answered: 4 findings (R25, R26, R27, R28). 3.18 USD. |
| i | Store, whole area | **Timed out at 180 s.** Cost not reported. Re-run as i1 and i2. |
| i1 | Store: migration and audit | Answered: R08, R09. 4.37 USD. |
| i2 | Store: transitions, generations, invitations, capacity | Answered: R10, R07. 6.63 USD. |
| j | Core and client, whole area | **Timed out at 180 s.** Cost not reported. Re-run as j1a, j1b, j2. |
| j1 | Profile, join, profile commands | **Timed out at 180 s.** Cost not reported. Re-run as j1a and j1b. |
| j1a | Profile document and ACL, generation and parsing | Answered: R37, R38. 2.27 USD. |
| j1b | Client `join` | Answered: no defects. 4.78 USD. |
| j2 | Client member commands and wire | Answered: R33, R34, R35. 6.14 USD. |
| k | Restore, repair, reconciler, Compose `purge` | Answered after about 122 s: R04, R05, R06. 7.34 USD. |
| l | Tests, whole area | **Timed out at 180 s.** Cost not reported. Re-run as l1, l2, l3. |
| l1 | Gate tests | Answered: R47, R48, R49, R36. 4.78 USD. |
| l2 | Controller tests | Answered: R42, R43, R44, R45, R50, R51, R52. 5.95 USD. |
| l3 | End-to-end, store, core, CLI, config, signer tests | **Timed out at 180 s.** Cost not reported. Re-run as l3a and l3b. |
| l3a | End-to-end tests | Answered: R40, R41, R46, R55. 6.75 USD. |
| l3b | Store, core, CLI, config, signer tests | Answered: R53, R54, R56. 7.07 USD. |

Costs are as Codex reported them: 18 answered calls and the two probes came to about 100 US dollars. Five timed-out calls reported no cost, so the true total is higher. The tool's 180 s limit applied whatever `timeout_ms` was passed; a call that ran past 120 s was moved to the background and still completed. Models: every answer came from `gpt-6-astra`. The driver was Claude (Sonnet).

## Not covered

- The driver built and ran nothing. Codex built and ran none of the crates; it says it ran extracted fragments in two calls (R37 and R38 parser functions, and the migration SQL in call i1). The driver did not rerun them. Every other finding is from reading source.
- The driver read the code behind R01 to R05, R07, R08, R11 to R18, R20 to R27, R29, R30, R33, R35 to R40, R42 to R45 and R47. It did not read R06, R09, R10, R19, R28, R31, R32, R34, R48 to R56; R41 and R46 rest on the build report. The table's "Checked" column says which.
- The real pod server (`solid-pod-rs-server`) is not in the repository. E3a.12 and E3a.13 against it, and whether a tenant can build the path depth R23 needs, rest on the gate's own tests and on the profile-spike report.
- `deploy/` was read for the `purge` service only. The Dockerfile, the image digests and `refresh-lock.sh` were not checked, and the build reports say the lock and the CLI hash still describe `0.1.0-alpha.2` until released.
- The backup manifest has no field naming the database schema (backup.rs:99). The contract's "Store" bullet requires schema 3 in the store, not in the manifest, so this is not counted as a defect. It is worth a decision.
- The Step 2 contract (`step-2.md`) was not in the snapshot; Step 2 behaviour was judged from the code and tests only.
- The e2e report says one scenario (`e3a_18_e3a_20_…`) stays red until a client mismatch is fixed. The commit message of 936faf4 says a departed key can rejoin. Whether that test now passes was not run.
- The rest of the test tree was read by Codex through each area's file list; `stratum-node-config` tests were covered only for E3a.26 and `stratum-signer` tests only for the manifest purpose.
- Host timing (E3a.6's 2 s bound, E3a.22, E3a.28) and the 310 s reasoning under real clock drift were not measured.
- Nothing outside the review file was edited, staged or committed.
