# Step 3a end-to-end suite and deployment: build report

Date: 4 December 2026. Scope: `crates/stratum-e2e` and `deploy/`. Contract: [step-3a.md](../../expectations/step-3a.md), revision 4. Nothing is committed or staged. No other crate was edited; Docker was not run.

## Outcome

- 15 new scenarios in `crates/stratum-e2e/tests/e2e/`, one per end-to-end check in the contract's table (E3a.18 and E3a.20 share one node so the 120 s grace is waited out once). Each runs the real `stratumd`, `stratum-gate`, `stratum-pod-launch`, the unmodified pod server and the `stratum` client.
- **One bug found in another crate, proven by the real binaries together:** a removed or cancelled key cannot rejoin through the real client (see [Mismatches](#mismatches-and-bugs-in-other-crates), item 1). `e3a_18_e3a_20_…` fails on it, at its last assertion, after exercising the node's half through a redemption signed outside the client.
- The Step 2 test `export::export_holds_the_owners_bytes_and_nothing_else` is fixed. `backup::backup_without_a_gate_fails_and_leaves_writes_open` was left alone; it failed at the start (baseline: 10 passed, 2 failed, the two known) and passes since the controller change in commit `dc9baa3` (a restarted gate takes over at once).
- The wire shapes of the controller, the gate and the client agree everywhere else: every route, body, answer and directory field in the table below was exercised by the real binaries. Two mismatches visible in the reports (a restarted gate refused for 310 s, archive manifests signed under the backup purpose) were fixed by commit `dc9baa3` while this work ran.
- `deploy/compose.yml` has the `purge` service; `deploy/README.md` has the purge procedure, the Step 2 upgrade order, re-application after a restore and the two settings; the version is bumped to `0.1.0-alpha.3`.

## Result

Final run, after the last edit, on the tree with commit `dc9baa3`:

```
STRATUM_TEST_POD_SERVER=<solid-pod-rs-server> cargo test -p stratum-e2e --no-fail-fast
test result: FAILED. 26 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 183.60s
```

- **Failing:** `removal::e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted`, at its last assertion (`removal.rs:600`). The first failed assertion is:

  ```
  the real client could not re-admit a removed or cancelled key:
  join of re-invited z: `stratum … join --invitation … --yes …` exited 7
  {"error":{"code":"refused",…,"message":"refused: the administrator removed this membership; ask them for a new invitation, which they can issue once the old pod data has been purged"},"exit_code":7}
  ```

  It is followed by the same refusal for the cancelled key D: exit 7 "the administrator cancelled this membership", where E3a.20 expects exit 36 at redemption, then 0. Every other assertion in the scenario passed, the node's half of E3a.20 included. This is mismatch 1 below.
- **Passing:** the other 14 Step 3a scenarios and all 12 Step 2 scenarios. They include `export::export_holds_the_owners_bytes_and_nothing_else` (fixed here) and `backup::backup_without_a_gate_fails_and_leaves_writes_open` (fixed by `dc9baa3`).
- **Run time:** 184 s for the whole target. The purge grace (about 120 s) and the quota measuring cycle dominate; those scenarios run in parallel with the rest.
- **Baseline before any change:** 10 passed, 2 failed (`export::…` and `backup::backup_without_a_gate…`), 122 s.

## Mismatches and bugs in other crates

### 1. A removed or cancelled key cannot rejoin with `stratum join` (bug, `stratum-node-cli`)

Proven end to end by `e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted`: after purge and a fresh invitation, `stratum join` exits 7 with "the administrator removed this membership; ask them for a new invitation, which they can issue once the old pod data has been purged". The same happens for a cancelled key with a fresh invitation ("the administrator cancelled this membership").

- **What the client does.** `crates/stratum-node-cli/src/join.rs`, `own_operation` (about line 402): before showing the notice and redeeming, `join` sends `GET /api/v1/admission/operation`. On a 200 whose `state` is `removed` or `cancelled` it returns `Err(removed())` or `Err(cancelled())`, exit 7. It never redeems.
- **What the controller sends.** `crates/stratum-controller/src/api/tenant.rs`, `operation` (about line 227): 200 with the stored row's `state` for any key that has a row, so `removed` and `cancelled` rows answer 200 with that state. A key with no row is 403.
- **What the contract says.** "Re-admission reuses the key's row, after purge. A `removed` or `cancelled` key with no pod data on disk can be invited and admitted again; the row returns to `reserved` under the next generation" and E3a.20 "After purge it is accepted; the member joins under the next generation … A cancelled key that never had pod data is admitted without a purge."
- **The node's half works.** The scenario carries on with a redemption signed outside the client (the same claim bytes the client builds). Then the redemption is accepted, the member is provisioned under generation 2, a rerun of `stratum join` confirms it, and the pod is empty with a new profile. A planted `<pk>.meta.json` gives 409 `pod_data_present` at redemption.
- **Suggested fix**, by the simpler mechanism: in the client, treat `removed` and `cancelled` from `operation` like "not a member": show the notice and redeem, and let the node decide (409 `pod_data_present` then gives exit 36). The controller's `operation` route reporting the stored state is reasonable and the contract does not ask it to hide old rows.
- Once fixed, the test passes without change: it tries the real client first and only records a refusal.

### 2. A restarted gate was refused for up to 310 s (`stratum-controller`): resolved

The controller report's `Directory::visit` refused a new boot identifier while the old one was live; revision 4 says the newest gate takes over at once. This made `backup::backup_without_a_gate_fails_and_leaves_writes_open` fail. Commit `dc9baa3`, which landed during this work, fixes it; that scenario passes in the final run. None of the new scenarios restarts a gate.

### 3. Archive manifests were signed under the backup manifest's purpose (`stratum-controller`, `stratum-signer`): resolved

The controller report (contract question 4) signed archive manifests with `stratum/backup-manifest/v1`; revision 4 requires a purpose of their own. Commit `dc9baa3` gives them one. `e3a_16_…` passes on the tree with that commit. It asserts only what is visible from outside, that `stratumd verify-archive` accepts the archive for its member and refuses it for another, and that the manifest's content names the member, generation, counts and size.

### 4. Two server codes have no client exit code (`stratum-node-cli`, minor)

`lease_expired` and `pod_unavailable` still exit 21 (unknown code), as the client report says. The gate sends `lease_expired` (`handler.rs`, `Refusal::lease_expired`); the gate report's line "503 `gate_unavailable` … for `lease_expired`" is a wording slip in that report, not a wire difference.

### Not a mismatch

A first run showed the card body on an unsigned `HEAD`. It was my helper's fault (it read a label such as `"GET active"` as the method); the gate sends no body for `HEAD`, as its report says.

## The wire shapes, reconciled

Each row was compared across the three reports and then exercised by the real binaries.

| Shape | Controller sends or expects | Gate or client sends or expects | Exercised by |
|---|---|---|---|
| Directory member | `{"pk","state":"provisioned"\|"active"\|"suspended","over_quota":bool}`; no `removed`, `cancelled`, `reserved` | Gate reads `state` as `DirectoryMemberState`, `over_quota` optional; never-listed states refuse the answer | Every scenario: suspended members listed (E3a.4–E3a.8, E3a.12, E3a.15), removed members absent (E3a.12, E3a.17), `over_quota` true and back (E3a.21) |
| `member suspend` | `POST /api/v1/members/{pk}/suspend`, body `{node, operation_id}`; answer `{state, enforcement, directory_rev, suspension}` | Client sends core `MemberActionRequest`; requires `state: suspended`; `--wait` polls `GET /members/{pk}` until `enforced` | `Stack::suspend` in every suspension scenario |
| `member resume` | answer `{state}` | Client requires `provisioned` or `active` | E3a.7, E3a.8, E3a.17 |
| `member archive` | answer `{directory, entries, bytes, manifest}` | Client prints them; 15 min timeout | E3a.16, E3a.17 |
| `member remove` | body `{node, operation_id, require_archive}`; answer `{did, state, purge_not_before, archive, other_members_grants}` | Client sends core `RemoveRequest` with `require_archive` always written; with `--no-archive` requires `archive: "waived"`; ignores the two extra fields and prints its own grants notice | E3a.9, E3a.12, E3a.17, E3a.18 |
| `member show` | `MemberView` with `did`, `enforcement` (`null` unless suspended), `over_quota`, `pod_bytes`, `measured_at`, `purge_not_before`, `archive` | Client requires `did` to match and prints the raw view under `--json` | E3a.5, E3a.6, E3a.7, E3a.8, E3a.16, E3a.17, E3a.20, E3a.21 |
| Error codes | 403 `suspended`, 409 `archive_required`, 409 `pod_data_present`, 409 `conflict` | Client exits 34, 35, 36, 14 | E3a.4, E3a.7 (34); E3a.17 (35, 14); E3a.18 (36 at issue); E3a.20 (409 at redemption, raw) |
| Gate refusals | — | 403 `suspended` both roles; 507 `insufficient_storage`; 404 for a removed owner, 403 `forbidden` for a removed requester | E3a.4–E3a.8, E3a.15, E3a.17, E3a.21 |
| Profile read | — | Upstream `GET <path>`, `Host`, `Accept: text/turtle`, `Connection: close`, nothing else; answer the seven fields | E3a.12–E3a.15 (the upstream head compared byte for byte in E3a.14) |
| `admission/operation` for a removed or cancelled row | 200 with the stored `state` | Client stops with exit 7 | **Mismatch 1** |

## Scenarios

| Expectation | Scenario | Result | What it shows |
|---|---|---|---|
| E3a.4 | `suspension::e3a_4_suspended_requester_is_refused_although_the_acl_grants` | passes | A grants B read; B reads; B suspended; B's read of A's file is exit 34 and raw 403 `suspended`; A's ACL is byte-identical on the wire and on disk and still names B; A still reads. |
| E3a.5 | `suspension::e3a_5_suspension_needs_no_member_key_and_sends_nothing_to_the_pod_server` | passes | A recording proxy sits between the gate and the pod server; a positive control shows it sees a tenant read. B's key file is deleted; suspend (until `enforced`), `member show` and a refused signed request by B: zero bytes reach the pod server, and B's pod data hash (directory and sibling files) is unchanged. |
| E3a.6 (as far as it runs here) | `suspension::e3a_6_uploads_in_flight_are_refused_after_the_body_and_never_forwarded` | passes | Three uploads with half their body sent when B is suspended (B into B's pod, A into B's pod, B into A's pod, each with a write grant so they would otherwise succeed): each is 403 `suspended` after the body, the proxy never saw its request line, nothing is stored, and the gate logged `suspended_after_body` three times. An 8 MiB read forwarded before the suspension completes intact. Two control loops of signed reads (each a new event, by nonce) show every answer before the first refusal was 200 and every answer after is 403 `suspended`, so no replay stands in for it. Measured times are below. |
| E3a.7 | `suspension::e3a_7_resume_returns_each_remembered_state_and_a_withdrawn_grant_stays_withdrawn` | passes | B (`active`) and P (`provisioned`, redeemed but never confirmed) suspended; both refused on their own pods, A refused on B's; A withdraws B's grant during the suspension. Resume gives `active` and `provisioned`; both read and write their pods again, A reads B's again under B's grant, and B's read of A's pod is 403 `forbidden`. |
| E3a.8 | `restore3a::e3a_8_suspension_and_resumption_survive_a_restart_and_backup_and_restore` | passes | Three fixtures (S suspended; P suspended and resumed to `provisioned`; R suspended and resumed to `active`) and an untouched A. After a controller restart and the gate's poll in the new epoch, the states and access hold. A backup restored into fresh directories prints the four members with state and generation (`restore` and `verify-restore`); each pod's data hash equals the original; the new gate's first directory refuses S in both roles and admits P, R and A. |
| E3a.9 | `restore3a::e3a_9_restore_reinstates_the_membership_the_backup_held` | passes | A backup taken before X's suspension, Y's removal and Z's removal and purge restores all three `active` in generation 1, printed by both commands with the re-apply line; Z's purged data is back. Following the guide (node and pod server first, suspend and remove again, then the gate), the gate's first directory refuses X (`suspended`) and Y and Z (`forbidden`). |
| E3a.11 | `profile::e3a_11_join_writes_the_profile_and_profile_init_and_show_work` | passes | `join` reports both written; the card and ACL on disk are exactly core's texts; `profile show` with no key file returns the card. With the profile removed on disk (a member from before Step 3a), `profile show` is exit 13, `profile init` writes both, and a repeat reports `kept` and rewrites nothing (modification times unchanged). |
| E3a.12 | `profile::e3a_12_profile_is_served_for_listed_owners_and_404_otherwise` | passes | Unsigned `GET` and `HEAD` served for an `active`, a `provisioned` (who wrote it with `profile init`) and a `suspended` owner, with only the permitted fields and their values. A stranger and a removed member (whose card is still on disk) get identical 404s. The pod root, a private file and a private neighbour in `profile/` are 401. |
| E3a.13 | `profile::e3a_13_a_public_default_on_profile_still_leaves_neighbours_refused` | passes | With a public `acl:default` on `profile/`, the pod server asked directly serves the listing and a neighbour unsigned (200). Through the gate the card is still served, while the listing, `profile`, the neighbour, `card.acl`, `card.meta`, `card?x=1`, a bare `?` and `Card` are 401, `profile//card`, `./` and `%2e` are 400, an upper-case key is 404 and an empty `Authorization` is 401. |
| E3a.14 | `profile::e3a_14_the_upstream_request_is_fixed_and_unservable_cards_are_404` | passes | With the caller sending `Accept: application/ld+json`, conditional, range, cookie and forwarding fields, the gate's upstream request is byte for byte the fixed four-line head. An unsigned read then a signed one on one connection: both answered, the second forwarded with its signature. An owner-only ACL, a deleted card and a card rewritten as `text/plain` are each the stranger's 404, field for field; restoring each brings the 200 back. |
| E3a.15 | `profile::e3a_15_a_suspended_members_profile_stays_readable_and_nothing_else` | passes | B suspended: B's card served unsigned (`GET`, `HEAD`, `profile show`); B's other resources 401 unsigned; signed reads by B and by A (granted) of B's card and file, and B's write to the card, are 403 `suspended`. Q, suspended before writing any profile, is 404 and `profile show` exit 13. |
| E3a.16 | `removal::e3a_16_archive_holds_exactly_what_the_tenant_wrote` | passes | Archive refused while B is active (409). After the suspension is enforced and the gate past its first minute, A's write loop meets the pause (503 with `Retry-After`, only during the archive) and resumes. The directory holds exactly two files; the decrypted tar holds exactly B's pod data on disk and every byte B wrote, nothing of A's; the response's byte count and the signed manifest's member, generation, counts and size agree; `verify-archive` accepts it for B and refuses it for A. |
| E3a.17 | `removal::e3a_17_remove_needs_an_archive_or_a_waiver` | passes | `remove` of an active member is 409. Suspended B still holds a slot (a third join on a full node is `capacity_exhausted`). `remove` without an archive is exit 35; archive, resume, write, suspend, remove is exit 35 again and the claim is gone. `--no-archive` records the waiver, prints the grants notice and a `purge_not_before` at least the floor away. C, archived in its suspension, is removed citing that archive. A removed key is 403 `forbidden` as requester and the same 404 as a stranger's pod as owner; the slot is freed (the waiting invitee joins); both pods stay on disk. |
| E3a.18, E3a.19, E3a.20 | `removal::e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted` | **fails** (mismatch 1, last assertion) | Z removed with a waiver: an invitation for Z is exit 36. Purge is refused while `serve` holds the lock, for active A and inside the grace; nothing deleted. After the grace Z's data is intact (E3a.19). Purge prints the waiver and who gave it before the first deletion, lists every entry of Z's pod (directory and sibling files), leaves A's pod hash and a prefix-neighbour file `<pk>0.acl` untouched, and the audit chain verifies. Restarted, Z is invited and rejoins under generation 2 with an empty pod and a new profile; the generation 1 operation ID is 409. A cancelled key with no pod data is invited again; with a planted `<pk>.meta.json` the redemption is 409 `pod_data_present`; removed, it joins under generation 2. The real client's refusals (mismatch 1) are collected and asserted last. |
| E3a.21 | `quota::e3a_21_a_pod_over_its_quota_refuses_puts_until_cleared` | passes | With a 256 KiB limit, A writes past it; within the measuring cycle `member show` reports `over_quota` with `pod_bytes` above the limit. A's `PUT` is exit 30; a raw `PUT` announcing 1 MiB that never arrives is answered 507 `insufficient_storage` at once; `GET` and `HEAD` work; B writes and reads. After A's `DELETE` the next measurement clears the flag and A writes again. |
| Step 2, E2.21 | `export::export_holds_the_owners_bytes_and_nothing_else` | passes | Now expects `profile/card` and `profile/card.acl`: both are the standard texts on disk and in the archive, `card.acl` is in the manifest's `acls`, and the card's recorded content type is `text/turtle`. |

### Step 2 scenarios in the final run

| Scenario | Result |
|---|---|
| `admission::admission_refusals_change_nothing` | passes |
| `backup::backup_under_traffic_and_restore_with_pods` | passes |
| `backup::backup_without_a_gate_fails_and_leaves_writes_open` | passes (failed at the start; fixed by `dc9baa3`, test untouched) |
| `export::export_holds_the_owners_bytes_and_nothing_else` | passes (expectation updated here) |
| `isolation::tenants_are_isolated_through_the_gate` | passes |
| `launcher::registration_stays_closed_and_readyz_reports_the_pod` | passes |
| `lifecycle::fresh_node_to_two_active_tenants` | passes |
| `nonce::a_nonce_tag_makes_same_second_requests_distinct_everywhere` | passes |
| `refusals::gate_refuses_before_the_pod_server_and_provisions_nothing` | passes |
| `repair::cancel_frees_the_slot_of_a_member_that_cannot_be_provisioned` | passes |
| `repair::repair_restores_a_missing_root_acl` | passes |
| `restart::controller_restart_does_not_interrupt_pod_traffic` | passes (failed once on the port race fixed below) |

### E3a.6 measured times (here, not the host trial)

From the scenario's output, debug builds on this container, with two control loops running:

| Run | Request by B: from `member suspend` started | from it returned | Request to B's pod: from started | from returned |
|---|---|---|---|---|
| Final full run | 46 ms | 13 ms | 45 ms | 12 ms |
| Earlier full run | 40 ms | 7 ms | 47 ms | 14 ms |
| Scenario alone | 34 ms | 2 ms | 40 ms | 8 ms |
| Scenario alone, again | 34 ms | 4 ms | 32 ms | 2 ms |

"Started" is just before the `stratum member suspend` process was spawned; "returned" is when it exited, which is after the controller's commit. The controller's commit lies between the two, so the time from the commit to the first 403 `suspended` is at most the first figure in each pair. Here it was under 50 ms in every run, against the contract's 2 s bound for the host trial.

## What could not be covered end to end, and why

| Expectation or part | Why | Where it is covered |
|---|---|---|
| E3a.6's 2 s bound on the target host | A host trial. The times measured here are recorded above. | Host trial |
| E3a.14: the 33rd concurrent unsigned read, the 10 s deadline, an oversize card | Needs a pod server that stalls or serves more than 64 KiB under a `text/turtle` label on demand; the real one does neither on cue. | Gate tests `profile::e3a_14_*` |
| E3a.16: 409 while a backup or another archive runs; refusal while `enforcing` | The gate acknowledges a revision within milliseconds, so `enforcing` cannot be held open end to end; racing two long operations is timing-dependent. | Controller tests `e3a_16_archive_is_refused_while_enforcing_or_quiescing` |
| E3a.18: kill points, a link swapped in, a nested mount | Need fault injection inside the purge or `unshare`, which this container forbids. | Controller tests `e3a_18_*` |
| E3a.20: an invitation from generation 1 does not admit generation 2 | Removal revokes every unredeemed invitation for the key, so through the routes no generation 1 invitation survives into generation 2; the generation check behind it is reachable only in the store. | Store tests |
| E3a.17: removal revokes the key's unredeemed invitations | Not asserted end to end (an invitation can be issued for a suspended key, so this could be added); not added after the final run, to keep the checks above current. | Controller test `e3a_17_remove_needs_an_archive_or_a_waiver` |
| E3a.18: refusal while `restore` holds the lock; a clock behind the last audit entry | The first needs a `restore` held open mid-run; the second needs the clock set back. Purge's refusal while `serve` holds the lock is shown end to end. | Controller tests `e3a_18_purge_refusals_and_the_shared_lock`, `e3a_18_purge_refuses_a_clock_behind_the_audit_log` |
| E3a.21: the flag landing while a `PUT` body is arriving | Needs the measurement to land inside one upload's body, which the 60 s interval does not allow on cue. | Gate test `suspension::e3a_21_quota_flag_landing_mid_upload_is_507` |
| E3a.21: a limit of 0, a stale or failed measurement, a restart keeping the flag | Need a controlled clock or a failing walk. | Controller tests `e3a_21_*` |
| E3a.10's race for the last slot | A store race. Holding and freeing a slot is shown end to end in E3a.17. | Store tests |
| E3a.22, E3a.28 | Host trials. | — |

### Knobs the binaries do not offer

- **The 120 s purge floor** (`MIN_PURGE_GRACE` in `stratum-store`) is a constant, and `stratumd` has no override. The controller's tests do not shorten it either: `tests/step2/e3a_purge.rs` runs the node on a `ManualClock` and advances it past `purge_not_before` (for example `node.clock.advance(400)`), which the binary cannot do. The two scenarios that purge configure `membership.removal_grace_days=0` and wait until the clock passes `purge_not_before` (a helper fails at once if that is more than 150 s away). They run in parallel, so the suite pays about 2 minutes once.
- **The measuring interval** is 60 s from the end of the previous round. `ServeOptions::with_measure_interval` exists only in-process, not as a flag. E3a.21 polls `member show` for up to 180 s per change of the flag.
- **The gate's first minute**, during which it reports itself tainted, holds up the archive in E3a.16 and E3a.17 and the backups in E3a.8 and E3a.9; each waits it out, as the Step 2 backup scenario does.

## Harness changes (`tests/e2e/support/`)

- `proxy.rs` (new): a recording TCP proxy, opt in with `Stack::fresh_with(Upstream::Recorded, …)`. Only the gate goes through it; the controller reaches the pod server directly.
- `offline.rs` (new): `stratumd restore`/`verify-restore` (moved from `backup.rs`, now returning what each printed), `purge`, `verify-archive`, the `age` identity, `only_backup` (which ignores archive directories beside backups), and the contract's definition of a pod on disk (`pods/<pk>` and every `pods/<pk>.<suffix>`), written independently of the controller's, with a hash over it.
- `stack.rs`: lifecycle helpers (`suspend` until enforced, `resume`, `show`, `member_action` with `--yes`), `redeem_raw`/`redeem_only`/`admit_provisioned` for `provisioned` members, signed requests with a nonce tag and a chosen content type (`Tenant::signed_request`, `Stack::signed_as`), unsigned requests, `start_all`, and the administrator's DID.
- `http.rs`: reading a response from an open connection, for uploads and kept-alive connections.
- `mod.rs`: a root ACL with grants, `put_acl`, the client exit codes asserted, `GRACE_ZERO` and `wait_for_purge`.
- `backup.rs` uses the moved helpers; none of its assertions changed.
- **A race in the Step 2 harness, fixed.** `free_port()` bound port 0, read the port and released it; the launcher bound it later. Meanwhile any other port-0 bind among the parallel stacks (a gate, a controller, a recording proxy) could be handed the same port. One full run failed this way: `restart::controller_restart_does_not_interrupt_pod_traffic` saw "pod server answered 415", then "unreachable", during its first join. Pod ports are now taken in turn from 20000–31999, below the kernel's ephemeral range (32768–60999 here), starting at a random point, and each is checked free before use, so no port-0 listener can take one.

## Deployment

### `deploy/compose.yml`

- New service `purge`, shaped like `restore`: profile `purge`, the node image, `network_mode: none`, `restart: "no"`, the shared hardening (UID 65532, read-only root, no capabilities, `no-new-privileges`, tmpfs `/tmp`). It mounts `state` at `/var/lib/stratum` (the parent of the state directory, so it shares the lock file `/var/lib/stratum/.state.lock` with `serve` and `restore`) and `pods` read-write. Its command is `purge --state-dir /var/lib/stratum/state --pod-data-dir /var/lib/stratum-pods --member ${STRATUM_PURGE_MEMBER:-}`. An empty variable fails in `stratumd`'s argument parsing before anything is opened (checked: `stratumd purge … --member ''` exits 2 with "invalid value '' for '--member <MEMBER>': missing did:nostr: prefix", and no lock file is created).
- The node's pod data mount stays read-only. No network, port, volume or long-running service was added.
- The five image tags are `0.1.0-alpha.3`.
- **Validation:** parsed with PyYAML: five services, the merge key applied to `purge`, the profile, `network_mode`, volumes and command as above. `docker compose config` was **not** run: Docker is not available to me here.

### `deploy/README.md`

- The `purge` row in the services table and a `purge` column in the volume table, with the shared lock (`/var/lib/stratum/.state.lock`: `<parent>/.<state dir name>.lock`, `statelock.rs`) and its ownership requirement.
- **Settings added in Step 3a:** `limits.pod_bytes_per_tenant` and `membership.removal_grace_days`, with defaults, zero behaviour, the 120 s floor and the soft quota.
- **Suspend, remove and purge a member:** suspend, show, resume; archive then remove, or `--no-archive`; then the purge as one stop command (`docker compose -f deploy/compose.yml stop`), the purge run (`STRATUM_PURGE_MEMBER=… docker compose … --profile purge run --rm -T purge`) and the start command (`up -d`), with what purge refuses and that backups and archives keep their copies.
- **Restore:** start the node and the pod server only, re-apply every suspension and removal from the printed membership, and only then start the gate. Removal is re-applied with `--no-archive`, since an archive needs the gate, and the archive copied off before the disaster stays the copy of record. A purged member's data comes back and must be removed and purged again after a new grace.
- **Upgrading a Step 2 deployment:** back up and check the backup by restoring it into a separate project, upgrade the gate first, then the node and pod server, suspend nobody until both are done, and no downgrade short of restoring that backup with the Step 2 images.
- The install line is `0.1.0-alpha.3`; the Step 1 upgrade note now says the new binary migrates through every version and that the gate-first order does not apply.
- No host, user, address or local path is named.

### `deploy/Dockerfile` and the pins

- `STRATUM_VERSION` is `0.1.0-alpha.3` (and the build comment). The image's version check would otherwise fail against the workspace's `0.1.0-alpha.3`.
- No other Dockerfile change is needed: no new crate, binary, mount point or system dependency. `registry-workspace.sh` and `.dockerignore` need nothing new: there is no new internal crate, and no internal crate uses `include_str!` or `include_bytes!` (checked by grep).
- `deploy/Cargo.lock` and `deploy/stratum-node-cli.sha256` still describe `0.1.0-alpha.2` (the lock's `stratum-node-core` entry is `0.1.0-alpha.2`). `refresh-lock.sh` was not run, as instructed. Until it is, after `0.1.0-alpha.3` is published, the image build fails at `--locked`. `refresh-lock.sh` checks all five image tags and the install line, which now agree with the Dockerfile.

## Contract questions

1. **Re-applying a removal after a restore.** The removal's archive claim is gone with the restore, and a new archive needs the gate running, which the guide forbids until re-application is done. The guide therefore says to re-apply removals with `--no-archive`, recording a waiver, and to keep the archive copied off before the disaster. The contract could say this explicitly.
2. **A purged member after a restore** has their data back from the backup and must be removed and purged again, with a new grace. The contract's accepted limit covers it in substance; the guide says it.

## Check outputs

All three run as given, with `CARGO_TARGET_DIR` set to the brief's directory and `STRATUM_TEST_POD_SERVER` set, after the last edit.

`cargo fmt -p stratum-e2e -- --check`: exit 0, no output.

`cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings`: exit 0.

```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.16s
```

`cargo test -p stratum-e2e --no-fail-fast`: exit 101 (one failure, above).

```
     Running unittests src/lib.rs
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/e2e/main.rs
test result: FAILED. 26 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 183.60s
   Doc-tests stratum_e2e
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```

## Unfinished

- No `SendMessage` tool was available in this session, so mismatch 1 is reported here and in the final message rather than as soon as it was proven.

- `e3a_18_e3a_20_…` stays red until the client accepts re-admission (mismatch 1). No change to the test is needed then.
- Not done, as instructed: Docker (`docker compose config` included), `refresh-lock.sh`, the host trials, and any change outside `crates/stratum-e2e`, `deploy/` and this report.
