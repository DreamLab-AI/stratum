# Step 3a review fixes: `stratum-node-cli` and `stratum-e2e` (R33, R34, R35, R54; R36, R40, R41, R55)

Date: 4 December 2026. Scope: `crates/stratum-node-cli` and `crates/stratum-e2e` only, in the primary checkout. Nothing is staged or committed. The findings are in [step-3a-code-review.md](../../expectations/step-3a-code-review.md); the contract is [step-3a.md](../../expectations/step-3a.md), revision 4.

**Changes another crate or a user can see (all additive):**

- `stratum_node_cli::exit::LEASE_EXPIRED` (37) and `exit::POD_UNAVAILABLE` (38) are new public constants, and `exit::for_server_code` maps `lease_expired` and `pod_unavailable` to them. Both codes exited 21 (unknown server error) before. Anything that tested for 21 on these two codes must now test for 37 or 38. No other public signature, and no wire format, changed.
- `CliError::hint` now has text for `lease_expired` and `pod_unavailable`.
- `member suspend --wait` now always reads the member before reporting enforcement. A resend of an old suspension after a resume exits 7 where it used to exit 0. Under `--json`, `waited_secs` is now always a number when `--wait` is given; it was `null` when the answer already said `enforced`.
- `member remove` refuses an answer of `waived` to a request that required an archive (exit 7).

## Outcome

| Finding | Verdict | Change | Test | Shown failing against |
|---|---|---|---|---|
| R33 | Confirmed, fixed | `--wait` always calls `wait_enforced`, whose first `GET` is the current read; the printed enforcement is the read's | `lifecycle::e3a_2_a_wait_after_a_stale_enforced_answer_reads_the_member_first`; end to end `suspension::e3a_25_resends_through_the_real_client_get_the_stored_answer` | HEAD `lifecycle.rs`: exit 0 with "enforced" for an active member |
| R34 | Confirmed, fixed | Every read in the wait is bounded by the time left, at least 1 s (`Client::get_with_timeout`); a read cut off by the deadline is `TimedOut` (exit 8), not `Unreachable` (exit 2) | `lifecycle::e3a_2_a_held_read_does_not_outlast_the_wait` | HEAD `lifecycle.rs` and `client.rs`: the 8 s held read ran to its end (elapsed ≥ 8 s, bound 5 s) |
| R35 | Confirmed, fixed | The answer's archive must match the request: `waived` for `--no-archive`, an archive reference otherwise; either mismatch is exit 7 | `lifecycle::e3a_17_an_answer_that_contradicts_the_archive_request_is_refused` (both directions) | HEAD `lifecycle.rs`: a `waived` answer to a required archive exited 0 |
| R54 | Half fixed, half rejected | 412 half: the stand-in gate now stores a competing card when it answers 412, and the test asserts those bytes survive and only one PUT was sent. Replay half: rejected, already covered against the real controller (below), and now also end to end | `profile::e3a_11_a_replacement_lost_to_a_concurrent_change_writes_nothing`; `suspension::e3a_25_resends_through_the_real_client_get_the_stored_answer` | Mutation in `profile.rs` (an unconditional PUT after the 412, still reporting the refusal): the new test fails, the old test passed |
| R36 | Rejected, agreed with the review | None | `profile::e3a_15_a_suspended_members_profile_stays_readable_and_nothing_else` already suspends an `active` member with a card and a `provisioned` one with none | — |
| R40 | Confirmed, fixed | A second recorder sits between the controller and the pod server (`Upstream::RecordedBoth`); the scenario asserts that during the suspension the controller sent only the health read `/readyz` causes | `suspension::e3a_5_suspension_needs_no_member_key_and_sends_nothing_to_the_pod_server` | A tenant provisioned inside the window: the controller's `POST /_admin/provision/<pk>` is caught |
| R41 | Confirmed, fixed as far as it runs here | Invitation revocation on removal and generation 1 invitations refused after purge, end to end | `removal::e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted` | New coverage (see below) |
| R55 | Confirmed, fixed | Others' access to a resumed `provisioned` owner's pod is checked before, during and after; an upload whose body was arriving when the quota flag landed is refused after the body and never forwarded | `suspension::e3a_7_…`, `quota::e3a_21_a_pod_over_its_quota_refuses_puts_until_cleared` | New coverage (see below) |

Also in this brief:

- **`lease_expired` and `pod_unavailable`** now have exit codes 37 and 38, each with a hint. The module table, `--help`, the README table and the README's hint list are updated. Test: `tenant::gate_lease_expired_and_pod_unavailable_have_their_own_exit_codes` (through the stand-in gate), plus both codes added to `lifecycle::the_new_error_codes_map_to_their_exit_codes_with_a_hint`. Removing the two mapping lines makes both tests fail (exit 21).
- **A departed key with a new invitation** (the lead's `own_operation` change). The stand-in gate now models re-admission. For a removed or cancelled key, `redeem` is 409 `pod_data_present` while the key is marked as holding pod data. Otherwise the invitation is consumed and the member goes back to `reserved` with an empty pod. New tests:
  - `tenant::e3a_20_a_removed_key_with_a_new_invitation_redeems_and_joins`: a redeem POST is recorded, and the member ends `active` with the old resource gone;
  - `tenant::e3a_20_a_cancelled_key_with_a_new_invitation_is_admitted_again`;
  - `tenant::e3a_20_a_removed_key_with_pod_data_present_exits_36_with_the_hint`: exit 36, the hint names `stratumd purge --member`, and the only POST is the redeem.

  The `join` rustdoc (step 2 and `# Errors`) now describes the departed-key path; `join.rs` has no code change from me.

  `a_cancelled_membership_stops_join` asserted the old behaviour, so it was replaced. The two remaining `cancelled()` paths keep their coverage: `a_redemption_answered_cancelled_stops_join` and `a_membership_cancelled_during_the_wait_stops_join`. **Mutation:** with the old `Cancelled => Err(cancelled()), Removed => Err(removed())` arm restored in `join.rs`, four of these tests fail. `join.rs` was then restored; at that point its diff against HEAD was empty.
- **A defect found in passing (client, fixed).** The four existing hint strings in `error.rs` (`suspended`, `archive_required`, `pod_data_present`, `insufficient_storage`) held literal runs of 18 spaces mid-sentence, a lost `\` line continuation, so every `hint:` line printed with gaps. They are now proper continuations. `the_new_error_codes_map_to_their_exit_codes_with_a_hint` now asserts that each hint is one line with single spaces. Reintroducing the gap in the `suspended` hint fails it.

## Per finding

### R33: `suspend --wait` trusted a stored answer's enforcement. CONFIRMED

- **Claim checked:** `lifecycle.rs` entered the wait only when the POST's answer was not `enforced`. On a resend, the answer is the one stored at commit.
- **Fix:** with `--wait`, `wait_enforced` is always called. Its first `GET /api/v1/members/<pk>` is made at once, and the enforcement printed is the read's. The "is enforcing; waiting" note is still printed only when the answer said `enforcing`. A member who is no longer under that suspension gives exit 7: "<did> is now active (suspension 1), so suspension 1 will not be enforced". The message no longer says "while waiting", because the first read can find it straight away.
- **Test:** the fake node now has `suspend_answer_enforcement`. With it set to `"enforced"`, the test does `suspend --operation-id s-1`, then `resume`, then `suspend --operation-id s-1 --wait=30`. It expects exit 7, "is now active", no "enforced" on stdout, and a recorded `GET` of the member.
- **End to end (reasoning, not run against the old client):** the real controller's stored answer says `enforcing` (the gate cannot have polled within the transaction), so the old client would also have entered the wait and refused. The bug needs a stored `enforced`, which only the fake node produces. The e2e resend scenario pins the current behaviour across the real controller.

### R34: the wait's reads used the 30 s request timeout. CONFIRMED

- **Fix:** `Client::get_with_timeout` (crate-private) sets `timeout_global` per request, as `post_with_timeout` already did. Each read inside the wait is allowed `clamp(time left, 1 s, 30 s)`, so the wait ends at most about a second after its limit. The 1 s floor lets the final read, made when the wait has all but run out, still be answered. If a read fails as unreachable and the deadline has passed, the result is `TimedOut` (exit 8). A refused connection before the deadline stays exit 2.
- **Test:** the fake node can hold `GET /api/v1/members/<pk>` (`stall_member_reads = 8 s`). With `--wait=1` the test expects exit 8, "still enforcing after 1 s", and an elapsed time under 5 s. On HEAD it took more than 8 s.

### R35: a `waived` answer to a required archive was accepted. CONFIRMED

- **Fix:** one `match` on `(require_archive, answer.archive)`. `(true, Archive)` and `(false, Waived)` pass, and every other pair is exit 7 with a message naming the mismatch. `RemovalArchive` is `#[non_exhaustive]`, so a future variant is refused rather than printed as a waiver.
- **Test:** both mismatches are forced through the fake node's override. Each gives exit 7, the matching message and no "removed" line.

### R54: replay and 412 answers came from fakes. PARTLY CONFIRMED

- **412 half, confirmed and fixed:** the stand-in's `fail_once(412)` left the stored card unchanged, so "nothing was written" was never tested against a store that had changed. The new `lose_race_once(path, …)` stores competing bytes and answers 412. The test now asserts that the competing card is what the store holds and that exactly one PUT was sent. **Mutation:** in `profile.rs`, after the 412, an unconditional `put_turtle(…, Precondition::None)` followed by the same refusal. The new test fails ("the competing card survives"), while the old test, run against the same mutation, passed.
- **Replay half, rejected for the client crate:** a client-crate test cannot reach the real controller; the client's tests show the bytes it sends. The controller's tests show the answers, but not for every route:
  - `crates/stratum-controller/tests/step2/e3a_lifecycle.rs::e3a_25_routes_need_the_administrator_and_bind_operation_ids` covers a `suspend` resent exactly and re-signed (identical bytes, nothing audited), and 409 for another action, another member and another body (on `remove`).
  - `e3a_archive.rs::e3a_25_an_archive_resend_is_answered_before_the_work` covers an `archive` resend.
  - Neither resends `resume` or `remove`. Those two are covered only by the new end-to-end scenario below.
- **Added end to end anyway:** `suspension::e3a_25_resends_through_the_real_client_get_the_stored_answer` runs the real client against the real controller:
  - `suspend` resent with the same ID gives the same state, suspension and revision;
  - the same ID for `resume` is exit 14;
  - `resume` resent gives the stored answer;
  - the stale `suspend --wait` after the resume is exit 7;
  - `remove --no-archive` resent gives the same archive and `purge_not_before`;
  - the same ID without `--no-archive` is exit 14.

  `archive` is left out here: it needs the gate's first 61 s to pass, and the controller test above covers it.

### R36: E3a.15 has no suspended member. REJECTED (agreed)

`e3a_15_a_suspended_members_profile_stays_readable_and_nothing_else` suspends B, who is `active` with a card, and Q, admitted `provisioned` with none. It reads B's card unsigned with GET, HEAD and `profile show`, and checks that every other unsigned and signed request is refused. Q's card is 404. This matches the review's own rejection; no change.

### R40: the recorder could not see the controller. CONFIRMED

- **Fix:**
  - `Upstream::RecordedBoth` starts a second `Recorder`, which `start_controller` passes as `--pod-upstream`.
  - The recorder now also keeps each connection's bytes, and `request_lines_since(n)` lists every request line on the connections accepted after the first `n`.
  - The docs in `main.rs` and `proxy.rs` that said the controller always talks to the pod server directly are corrected.
- **What can be asserted:** every administrator command calls `/readyz` first, and the controller answers it with `GET /.well-known/nodeinfo/2.1` to the pod server. A zero-byte assertion would therefore fail on correct code. The scenario asserts that every request the controller sent during the suspension window is exactly `GET /.well-known/nodeinfo/2.1 HTTP/1.1`, so nothing names B's pod and nothing is provisioned. The gate's recorder is still asserted at zero bytes.
- **Positive control:** the controller's recorder sees `POST /_admin/provision/<B's pk> HTTP/1.1` when B is admitted.
- **Mutation:** a tenant C is invited and redeemed inside the window, so the real controller provisions through the recorder. The scenario fails:

  ```
  the controller sent the pod server nothing but its health read during the suspension: ["GET /.well-known/nodeinfo/2.1 HTTP/1.1", "GET /.well-known/nodeinfo/2.1 HTTP/1.1", "POST /_admin/provision/28afd6…006a HTTP/1.1"]
  ```

  The old assertion, on the gate's recorder alone, has no view of that call. The mutation was then removed.

### R41: revocation on removal and old-generation invitations untested. CONFIRMED

Added to `e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted`, which already waits out the grace once:

1. Z joins with an invitation the test keeps (`z_first`), rather than through `admit`.
2. While Z is suspended, a second invitation for Z is issued (`z_unredeemed`) and is listed `issued`.
3. After `remove`, `z_unredeemed` is listed `revoked`, and `z_first` is not `issued`.
4. After purge, a generation 2 invitation is issued. Before it is redeemed, `z_unredeemed` and then `z_first` are each redeemed, signed outside the client, and each is 403 `invitation_refused`. Z is still `removed` at generation 1. Redeeming before purge is avoided, because `pod_data_present` could mask the refusal. **Control:** the generation 2 invitation, redeemed straight afterwards by the same key on the same node, admits Z. So the two 403s are about the invitations, not about the key or the node.
5. Z then joins with the generation 2 invitation through the real client (`redeemed: true`). The old files `z/one.txt` and `z/two.bin` are not on disk, and the unsigned card served is exactly `profile_card(Z)`. This tightens the empty-pod and new-profile check the review folds into R41.

Also, the `rejoin` fallback (redemption outside the client when the client refused) and the soft `pod_data_present` check are now hard assertions, because the client redeems for a departed key. Exit 36 is asserted with the JSON error's `hint` naming `stratumd purge --member`.

**Not reachable end to end:** an *issued* generation 1 invitation against a generation 2 row. Removal and cancellation revoke every unredeemed invitation, and an invitation for a departed key cannot be issued until purge, after which it is stamped with the next generation. So the generation check is defence in depth behind revocation. It is covered by the store's invitation tests (`crates/stratum-store`), not here.

### R55: resume of a `provisioned` owner and quota mid-upload. CONFIRMED

- **E3a.7:** P, `provisioned`, grants A read in P's root ACL. Before the suspension, A's request to P's pod is 404 (exit 13). A `provisioned` owner's pod admits only the owner, whatever the ACL grants (Step 2 rule 8, Step 3a step 8). During the suspension it is 403 `suspended`, and after the resume it is 404 again. A first draft expected A to read P's file. It failed against the real gate with 404 before any suspension, and the contract says the gate is right, so the test now asserts the `provisioned` rule.
- **E3a.21:** the stack now records the gate's upstream. Before the fill, a signed PUT to A's pod sends its head and half its body. The test checks there is no early answer, so the head was admitted. While the fill lands and the controller measures, one byte of the held body is sent every 2 s, inside the gate's 10 s idle limit and well inside its 300 s total. Once `over_quota` is set and a small probe PUT is 507 (the gate holds the flag), the rest of the body is sent. The answer is 507 `insufficient_storage`, the recorder shows no `PUT <target>`, and nothing is on disk.
- The held-upload helper moved from `suspension.rs` to `support/upload.rs` (with `trickle` and `answered_early`).
- **Mutation:** not shown here. The after-body quota check is in `stratum-gate`, which this brief may not edit. It is covered by `crates/stratum-gate/tests/gate/suspension.rs::e3a_21_quota_flag_landing_mid_upload_is_507` (and `e3a_21_over_quota_put_is_507_without_reading_the_body` for the head check).

## Needs the lead

- **E3a.16 and E3a.17 fail because of the controller engineer's uncommitted change.** `crates/stratum-controller/src/api/lifecycle.rs` now calls `pods.directory.archive_hold(…)` (R03, R20) and refuses `archive` with 409 "a gate replaced or forgotten by a controller restart may still hold a lease; archive is refused until it has run out: retry in 249 s". It does so on a freshly started stack whose only gate never went away. If that hold after every controller start is intended, both scenarios must wait it out before archiving: about 310 s from the controller's start, against the 61 s they wait now. That decision belongs with the controller change, so I have not worked round it.
- **`git stash` during the R54 mutation.** To run the old R54 test against the mutation, I used `git stash push`/`pop` on two of my own test files. Nothing was staged or committed, and the tree was restored; the diff of both files is the intended one.
- This work resolves `e2e-build.md` "Mismatch 1" (a removed or cancelled key could not rejoin through the client) and item 4 (`lease_expired` and `pod_unavailable` exited 21). `cli-build.md` still cites exit 21 for those codes.

- **Pod server version.** The only `solid-pod-rs-server` on this machine is 0.5.0-alpha.24. The controller pins 0.5.0-alpha.26, so the node reports itself `degraded`. That alone fails two Step 2 scenarios, `launcher::registration_stays_closed_and_readyz_reports_the_pod` and `backup::backup_under_traffic_and_restore_with_pods`. Neither touches code changed here. The whole suite should be rerun with the pinned server.

## Checks

Client, `CARGO_TARGET_DIR` as briefed:

```
cargo fmt -p stratum-node-cli -- --check                                   clean
cargo clippy -p stratum-node-cli --all-targets --locked -- -D warnings      clean
cargo test -p stratum-node-cli --no-fail-fast --locked                      224 passed, 0 failed (lib, bin, 14 test targets, doc tests)
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps --locked clean
```

End to end, `CARGO_TARGET_DIR` as briefed:

```
cargo fmt -p stratum-e2e -- --check                                        clean
cargo clippy -p stratum-e2e --all-targets --locked -- -D warnings           clean
RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-e2e --no-deps --locked      clean
```

### The whole end-to-end suite, run once

`STRATUM_TEST_POD_SERVER=<solid-pod-rs-server 0.5.0-alpha.24> cargo test -p stratum-e2e --no-fail-fast --locked`, started 2026-12-04T19:49:03Z. The tree was HEAD `3fca387` (the gate's review fixes, committed during this work) plus the shared uncommitted working tree, which includes the other engineers' in-progress controller, store and core changes. Result: 24 passed, 4 failed, in 186 s.

| Scenario | Result | First failed assertion (paths removed) | Cause |
|---|---|---|---|
| admission::admission_refusals_change_nothing | ok | | |
| backup::backup_under_traffic_and_restore_with_pods | FAILED | backup.rs:171, `stratum --json status` on the restored node exited 4: `"status": "degraded"`, `"pod": {"version": "0.5.0-alpha.24", …}` | Pod server version on this machine |
| backup::backup_without_a_gate_fails_and_leaves_writes_open | ok | | |
| export::export_holds_the_owners_bytes_and_nothing_else | ok | | |
| isolation::tenants_are_isolated_through_the_gate | ok | | |
| launcher::registration_stays_closed_and_readyz_reports_the_pod | FAILED | launcher.rs:73, NodeInfo `software.version`: left `"0.5.0-alpha.24"`, right `"0.5.0-alpha.26"` | Pod server version on this machine |
| lifecycle::fresh_node_to_two_active_tenants | ok | | |
| nonce::a_nonce_tag_makes_same_second_requests_distinct_everywhere | ok | | |
| profile::e3a_11_join_writes_the_profile_and_profile_init_and_show_work | ok | | |
| profile::e3a_12_profile_is_served_for_listed_owners_and_404_otherwise | ok | | |
| profile::e3a_13_a_public_default_on_profile_still_leaves_neighbours_refused | ok | | |
| profile::e3a_14_the_upstream_request_is_fixed_and_unservable_cards_are_404 | ok | | |
| profile::e3a_15_a_suspended_members_profile_stays_readable_and_nothing_else | ok | | |
| quota::e3a_21_a_pod_over_its_quota_refuses_puts_until_cleared | ok | | |
| refusals::gate_refuses_before_the_pod_server_and_provisions_nothing | ok | | |
| removal::e3a_16_archive_holds_exactly_what_the_tenant_wrote | FAILED | removal.rs:159, `member archive` exited 14: `conflict: a gate replaced or forgotten by a controller restart may still hold a lease; archive is refused until it has run out: retry in 249 s` | Controller's uncommitted `archive_hold` |
| removal::e3a_17_remove_needs_an_archive_or_a_waiver | FAILED | removal.rs:309, `member archive` exited 14: the same message | Controller's uncommitted `archive_hold` |
| removal::e3a_18_e3a_20_purge_deletes_one_pod_and_the_key_is_readmitted | ok | | |
| repair::cancel_frees_the_slot_of_a_member_that_cannot_be_provisioned | ok | | |
| repair::repair_restores_a_missing_root_acl | ok | | |
| restart::controller_restart_does_not_interrupt_pod_traffic | ok | | |
| restore3a::e3a_8_suspension_and_resumption_survive_a_restart_and_backup_and_restore | ok | | |
| restore3a::e3a_9_restore_reinstates_the_membership_the_backup_held | ok | | |
| suspension::e3a_25_resends_through_the_real_client_get_the_stored_answer | ok (new) | | |
| suspension::e3a_4_suspended_requester_is_refused_although_the_acl_grants | ok | | |
| suspension::e3a_5_suspension_needs_no_member_key_and_sends_nothing_to_the_pod_server | ok | | |
| suspension::e3a_6_uploads_in_flight_are_refused_after_the_body_and_never_forwarded | ok | | |
| suspension::e3a_7_resume_returns_each_remembered_state_and_a_withdrawn_grant_stays_withdrawn | ok | | |

Every scenario changed here passes in this run: E3a.5, E3a.7, E3a.18/E3a.20, E3a.21 and the new E3a.25.
