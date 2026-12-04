# Step 3a client: build report

Date: 4 December 2026. Scope: `crates/stratum-node-cli` only, plus the `Cargo.lock` entries its one new dev-dependency brings in (see [Needed from shared crates and shared files](#needed-from-shared-crates-and-shared-files)). Contract: [step-3a.md](../../expectations/step-3a.md), revision 3. Nothing is committed. Review findings for this crate: D13, D14, D20, D28, D33, D51, D52, D53.

## Outcome

- **Administrator commands are in:** `member suspend [--wait[=s]]`, `resume`, `archive`, `remove [--no-archive]` and `show`. They follow `member repair|cancel` for signing, operation IDs, `--yes`, behaviour without a terminal, output and exit codes. The request bodies are core's `MemberActionRequest` and `RemoveRequest`.
- **`join`** writes the profile card and then its ACL while the member is `provisioned`: after the probe, before `confirm`. It reads each first and creates with `If-None-Match: *` only what is missing, so a resumed join neither fails nor writes twice.
- **`profile init [--replace]`** and **`profile show <did>`** are in. `profile show` sends one unsigned `GET` and never reads a key.
- **Tenant handling:**
  - 403 `suspended` and 507 over quota get exit codes and a `hint:` line on `pod`, `export`, `profile init` and `join`.
  - `export` aborts on a suspension that lands mid-walk or mid-verification, and leaves no archive.
  - `join` by a suspended key stops before the notice and redeems nothing. It gives exit 7 when the operation route answers 200 with `state: suspended`, which is what the contract and the controller do, and exit 34 if the route refuses 403 `suspended` instead.
- **New exit codes:** 34 `suspended`, 35 `archive_required`, 36 `pod_data_present`. None was renumbered.
- **`CliError::hint()` is new.** It is printed as `hint:`, and as `error.hint` under `--json`.
- **All four checks pass**, run verbatim as the brief gives them (outputs below): fmt; clippy `-D warnings` with `--locked`; 216 tests passed, 0 failed (including 26 doctests); `cargo doc` with `-D warnings`.
- **No `unsafe`.** No `unwrap` outside tests, no stub, no TODO, no cryptography written.
- **New dependency:** one dev-dependency, `oxttl` 0.2.4 (`default-features = false`). It exists so tests compare parsed RDF statements (E3a.11, D53). It is test-only and not shipped (`include` already excludes `tests/`). Its MSRV is 1.87, against the workspace's 1.89. Licences: MIT or Apache-2.0, and `zerocopy` BSD-2/Apache/MIT.

## Requests each new command sends

All administrator requests go to the loopback API and are signed by the operator. The signed URL is `http://<--url authority><path>`, the body is the exact bytes signed, and each request has a fresh nonce. The fixed order is: `GET /readyz` (for the node DID), the prompt, the operation-ID note on stderr, then the request. Without `--yes` and with no terminal, nothing after `/readyz` is sent.

| Command | Method and path | Body (fields, in this order) | Answer read |
|---|---|---|---|
| `member suspend <did>` | `POST /api/v1/members/<pk>/suspend` | `{"node","operation_id"}` (core `MemberActionRequest`) | `SuspendResponse {state, enforcement, directory_rev, suspension}`. `state` must be `suspended`. |
| `member suspend --wait[=s]` | then `GET /api/v1/members/<pk>` every 2 s | none | `MemberView`. It stops at `enforcement: "enforced"`. It is refused if the state stops being `suspended` or the suspension number changes. It gives exit 8 at the deadline (default 330 s). |
| `member resume <did>` | `POST /api/v1/members/<pk>/resume` | `{"node","operation_id"}` | `ResumeResponse {state}`. Must be `provisioned` or `active`. |
| `member archive <did>` | `POST /api/v1/members/<pk>/archive`, 15 min timeout (the backup's) | `{"node","operation_id"}` | `ArchiveResponse {directory, entries, bytes, manifest}` |
| `member remove <did> [--no-archive]` | `POST /api/v1/members/<pk>/remove` | `{"node","operation_id","require_archive"}` (core `RemoveRequest`). `require_archive` is always written: `true`, or `false` with `--no-archive`. | `RemoveResponse {state, purge_not_before, archive}`. `state` must be `removed`. With `--no-archive`, `archive` must be `"waived"`, else exit 7. |
| `member show <did>` | `GET /api/v1/members/<pk>` | none | `MemberView`. `did` must be the one asked for, else exit 7. |
| `join` (new steps 6a/6b) | `GET /pods/<pk>/profile/card`, then on 404 `PUT` of the same path with `If-None-Match: *`, `Content-Type: text/turtle` and the body `profile_card(owner)`. Then `GET /pods/<pk>/profile/card.acl`, and on 404 `PUT` with `If-None-Match: *`, `text/turtle` and the body `profile_acl(owner)`. Each request goes through the gate, signed by the tenant, `Accept: */*`. | | A 412 on a create is re-read once (lost race). If the card is in conflict, the ACL is not read or written. |
| `profile init` | Same four requests as `join`. With `--replace` and a card in conflict, `PUT /pods/<pk>/profile/card` with `If-Match: <ETag from the GET>`. | | — |
| `profile show <did>` | `GET /pods/<pk>/profile/card` through the gate, **unsigned**: no `Authorization`, `Accept: text/turtle`, the exact path, no query. | | 200 must be `text/turtle`, at most 65 536 bytes; 404 gives exit 13, "no public profile". |

A resend sends identical bytes. Bodies have no time or random field, so the same `--operation-id` and flags give byte-identical bodies (unit test `lifecycle::tests::e3a_25_the_same_operation_and_flags_give_the_same_bytes`, integration test `e3a_25_a_resend_sends_identical_bytes_and_another_body_is_refused`). The retry note repeats `--no-archive` when it was given. Each resend is signed afresh, which is a new event; the node's operation binding (action, member, generation, body) is what makes it a replay.

## Expectations and the tests that cover them

Tests are in `tests/lifecycle.rs` (administrator, against the fake loopback node) and `tests/profile.rs` (tenant, against the stand-in gate). Each test name starts with its expectation ID.

| ID (client's part) | Test |
|---|---|
| E3a.1 suspend: the core body, signed, enforcement shown; 409 from another state | `e3a_1_suspend_sends_the_core_body_signed_and_reports_enforcement` |
| E3a.1 every new action asks first; no terminal and no `--yes` sends nothing | `e3a_1_suspend_without_yes_and_no_terminal_sends_nothing` |
| E3a.2 `--wait` polls `GET` until enforced; `--wait` before the DID does not swallow it; default 330 s | `e3a_2_suspend_wait_reads_the_member_until_enforced` |
| E3a.2 timeout gives exit 8; JSON report | `e3a_2_suspend_wait_json_and_timeout` |
| E3a.2 a wait stops if the member is resumed meanwhile | `e3a_2_a_wait_stops_when_the_member_is_resumed_meanwhile` |
| E3a.3 a suspended tenant: `pod get`, `pod ls`, `profile init` and `export` each give exit 34 with a hint; a member reading a suspended owner's pod gets the same | `e3a_3_a_suspended_tenant_gets_a_clear_refusal_on_pod_and_export` |
| E3a.3 a suspension during an export ends it with no archive or manifest | `e3a_3_a_suspension_during_an_export_ends_it` |
| E3a.3 `join` by a suspended key stops before the notice and redeems nothing: the operation route's 200 `state: suspended` gives exit 7; a 403 `suspended` from it gives exit 34 | `e3a_3_join_by_a_suspended_member_stops_before_the_notice` |
| E3a.5 (D51) suspend, show and resume contact only the loopback API; a gate in the environment sees zero requests; no member key exists in the fixture | `e3a_5_suspension_contacts_only_the_loopback_api` |
| E3a.7 resume returns to `provisioned` and to `active` | `e3a_7_resume_returns_the_remembered_state` |
| E3a.11 `join` writes the card then the ACL after the probe and before confirm, create-only, `text/turtle`, signed by the owner, with parsed statements equal to a hand-written set and no `acl:default` | `e3a_11_join_writes_the_card_then_its_acl_while_provisioned_before_confirming` |
| E3a.11 interrupted join: ACL committed but its answer lost, then rerun; and interrupted between card and ACL, then rerun. Exactly one card PUT and one ACL PUT in total. | `e3a_11_an_interrupted_join_resumed_neither_fails_nor_writes_twice` |
| E3a.11 a customised card that names the owner is kept; only the ACL is written | `e3a_11_a_customised_card_that_names_the_owner_is_kept` |
| E3a.11 `profile init` writes both; two repeats send only `GET`s | `e3a_11_profile_init_writes_both_and_a_repeat_changes_nothing` |
| E3a.11 an existing ACL is never changed, and a non-standard one is noted | `e3a_11_an_existing_acl_is_never_changed` |
| E3a.11 a card that does not name the owner: `join` notes it and continues with no ACL; `profile init` gives exit 7 and changes nothing; `--replace` writes with `If-Match: <etag>` | `e3a_11_a_card_that_does_not_name_the_owner_is_reported_and_left` |
| E3a.11 a card of another content type or over 64 KiB is a conflict | `e3a_11_a_card_the_gate_would_not_serve_is_a_conflict` |
| E3a.11 `--replace` losing a race writes nothing | `e3a_11_a_replacement_lost_to_a_concurrent_change_writes_nothing` |
| E3a.11 `profile show` is unsigned, exact path, `Accept: text/turtle`, and works with no key file at all | `e3a_11_profile_show_reads_without_a_signature` |
| E3a.11 `profile show` escapes control characters | `e3a_11_profile_show_escapes_control_characters` |
| E3a.15 (D20) 404 gives "no public profile" and exit 13; a suspended member's existing profile is still read; a suspended member with none gets 404 | `e3a_15_profile_show_404_is_no_public_profile_and_suspension_keeps_it` |
| E3a.16 archive is refused (409) until enforced, then prints the reference | `e3a_16_archive_needs_an_enforced_suspension_and_prints_the_reference` |
| E3a.17 (D28, D33) remove without an archive gives exit 35 with a hint; `require_archive: true` is always written; `--no-archive` states the waiver before anything is sent and after; the grants notice is printed | `e3a_17_remove_requires_an_archive_unless_waived` |
| E3a.17 remove after an archive cites it (JSON) | `e3a_17_remove_after_an_archive_cites_it_in_json` |
| E3a.21 over quota: `PUT` gives exit 30 with the quota hint; `profile init` on a correct profile still succeeds (it only reads); `GET` works | `e3a_21_over_quota_put_is_507_with_a_hint_and_profile_init_still_reads` |
| E3a.25 a lost answer is resent with byte-identical bodies; the same ID with another body, or for another action, gives 409 and exit 14 | `e3a_25_a_resend_sends_identical_bytes_and_another_body_is_refused` |
| E3a.25 `show` is current, never stored, signed; unknown member gives exit 13 | `e3a_25_member_show_reads_the_current_view` |
| E3a.25 a view naming another member is refused | `e3a_25_a_view_naming_another_member_is_refused` |
| New codes map to 34, 35 and 36 with a hint (human and JSON); no hint for others | `the_new_error_codes_map_to_their_exit_codes_with_a_hint` |
| Drift guard: no code in core's `ErrorCode::ALL` maps to "unknown", and each has a hint | `no_step_3a_error_code_is_unknown_to_the_client` |
| E3a.27 the new public items documented with examples; warning-free docs | Doctests on `SuspendOptions`, `RemoveOptions`, `DEFAULT_ENFORCEMENT_WAIT`, `ProfileInitOptions`, `CliError::hint`, `exit::for_server_code` and every new `Session` method (`no_run`); `cargo doc` output below |

Every `Fixture::run` still runs the Step 1 secret sweep. So every new test that runs the binary through the fixture also checks that no form of the operator secret or token reaches the output. The exceptions are `no_step_3a_error_code_is_unknown_to_the_client`, which does not run the binary, and the no-key half of `e3a_11_profile_show_reads_without_a_signature`, which runs it directly with an empty environment and no key file.

### Review findings

- **D13 (the ACL must keep the owner's Control).** The client writes core's `profile_acl`, which names the owner with Read, Write and Control. The ACL statement test above checks this against a hand-written set. The measured server behaviour (201 on write, 200 unsigned) is in [profile-spike.md](profile-spike.md) Q1/Q2. The client crate has no real-pod-server harness, and I did not build one. The gate engineer's in-progress `crates/stratum-gate/tests/real_pod.rs::e3a_12_profile_read_through_the_gate_against_the_real_pod_server` writes these exact core texts against the real server. I did not run it.
- **D14 (public card under a private root).** Same evidence. The end-to-end negative belongs to e2e.
- **D20.** "No public profile" with the reasons, and suspension keeps but does not create a profile: E3a.15 test.
- **D28.** The waiver is in the signed body, in the prompt, in human output and in JSON (`archive_waived`), and the client refuses a removal answer that does not record the waiver it asked for.
- **D33.** `remove` prints the grants notice (human `note:` line; JSON `grants_notice`).
- **D51.** Covered by the client test above. The pod-data hash and recording upstream are e2e's.
- **D52.** Restore fixtures are the controller's and e2e's. Nothing in the client.
- **D53.** The interrupted join, the customised card, the repeat, and parsed statements are compared against a set written by hand, not against core's own output.

## Wire behaviour other crates depend on

- **Controller:**
  - the five routes and bodies in the table above;
  - error codes `suspended`, `archive_required` and `pod_data_present` in the standard envelope;
  - `GET /members/<pk>` answering `MemberView`, whose `did` must match;
  - the suspend answer's `state` is `suspended`;
  - with `require_archive: false`, the remove answer's `archive` must be `"waived"`.
- **The `GET /api/v1/admission/operation` route.** The contract lets a suspended key read its own operation, and the controller in progress says the same in its module documentation. The client therefore expects 200 with `state: "suspended"` and stops `join` there, before the notice. A 403 carrying code `suspended` is also handled, as the suspension. Any other 403 or 404 means "not a member", and `join` goes on to the notice and redeem. Nothing is asked of the controller here.
- **Gate:**
  - 403 `suspended` must be in the envelope. On `HEAD` it has no body, so `export` checks with one `GET` of the pod root.
  - 507 `insufficient_storage` on `PUT`.
  - The unsigned `GET` of exactly `/pods/<pk>/profile/card` answering 200 with `Content-Type: text/turtle` (the client accepts parameters) and at most 65 536 bytes, or a 404.
  - The client sends `Accept: text/turtle` on that read.
- **The profile writes rely on these:**
  - the pod server honouring `If-None-Match: *` and `If-Match` through the gate ([pod-spike-3b.md](pod-spike-3b.md) X4/X9);
  - `GET` with `Accept: */*` returning the stored bytes and content type ([profile-spike.md](profile-spike.md) Q6);
  - an `ETag` on `GET`, which `--replace` needs and refuses to proceed without.

## Check outputs

All four were run on this crate only, with `CARGO_TARGET_DIR` set to the brief's directory, after the last edit.

`cargo fmt -p stratum-node-cli -- --check`: exit 0, no output.

`cargo clippy -p stratum-node-cli --all-targets --locked -- -D warnings`: exit 0, no warnings.
```
    Checking stratum-node-cli v0.1.0-alpha.3 (…/crates/stratum-node-cli)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.33s
```

`RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-node-cli --no-deps`: exit 0.
```
 Documenting stratum-node-cli v0.1.0-alpha.3 (…/crates/stratum-node-cli)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.50s
```

`cargo test -p stratum-node-cli --no-fail-fast`: exit 0. **216 passed, 0 failed, 0 ignored**, across 15 test binaries (the library's and binary's unit tests and 13 integration targets) and the doctests. The last edit after this run only reformatted one test with `cargo fmt`; that target was rerun and passed (15 of 15).

| Target | Passed |
|---|---|
| unit tests (lib) | 36 (33 before) |
| `config` / `export` / `key_files` / `membership` | 14 / 7 / 12 / 7 |
| `lifecycle` (new) | 15 |
| `profile` (new) | 15 |
| `round3` / `secrets` / `setup` / `sign_audit_backup` | 20 / 2 / 12 / 11 |
| `status_and_errors` / `tenant` / `url` | 10 / 23 / 6 |
| doctests | 26 (15 before) |

No test needed `STRATUM_TEST_POD_SERVER`.

## Contract questions

Each was decided by the trust boundary and the simpler mechanism.

1. **A card that does not name the owner during `join`.** The contract says `profile init` reports it and changes nothing. For `join` I chose to note it, leave the card, write no ACL, and still confirm. Blocking activation over a profile is worse, and publishing an unknown card by writing a public ACL beside it is not the client's to decide. `profile init --replace` fixes it.
2. **`--replace` and an existing ACL.** `--replace` replaces only the card. An existing ACL is never changed, as the contract says. When its bytes differ from the standard ACL the output says the card "may not be public".
3. **What qualifies as an existing card.** It must name the owner (core's `card_names_owner`), be stored as `text/turtle`, and be at most 64 KiB, because the gate serves nothing else unsigned. A card failing the last two is a conflict too.
4. **Read before write.** The contract suggests conditional writes. I read first and create with `If-None-Match: *`, because an over-quota owner's `PUT` is 507 before the gate could answer 412. A no-op repeat must not fail, and it now sends no write at all.
5. **`join` on an already active member** (a rerun) also runs the profile step. It is idempotent, and it writes a missing profile for members admitted before Step 3a.
6. **`--wait` syntax and default.** It is written `--wait` or `--wait=SECONDS` (`require_equals`), because `--wait <did>` would otherwise parse the DID as seconds. The default is 330 s, beyond the 310 s fallback.
7. **Exit code for a wait that runs out:** reuses 8 (`TIMED_OUT`), whose wording is now "a bounded wait ran out" in `exit.rs`, `--help` and the README.
8. **"No public profile" exits 13** (`NOT_FOUND`) with a normal stdout line, not an error report, so scripts can tell it apart.
9. **Hints are worded for every route** (a 403 `suspended` names "yours, or the pod owner's"; 507 names quota or low volume), because `CliError::hint()` keys on the code alone. This keeps the published enum's variants unchanged.
10. **A suspended key and `join`.** The operation route answers a suspended key's read with its state, as the contract allows. `join` reports that as a refusal with exit 7, as it already does for a cancelled membership. It does not fabricate the node's `suspended` error, so 34 is reserved for the node's own refusal.
11. **Retry after a lost answer.** The client does not resend administrator actions automatically, as `repair` and `cancel` don't. The note prints the exact flags to repeat.

## Needed from shared crates and shared files

- **`Cargo.lock` changed.** This is a shared file. The dev-dependency adds `oxttl`, `oxrdf`, `oxiri`, `oxilangtag`, `rand` 0.9, `rand_chacha` 0.9, `rand_core` 0.9, `ppv-lite86` and `zerocopy`(-derive). It also qualifies existing `rand`/`rand_core` 0.10 references as `rand 0.10.4`/`rand_core 0.10.1`, which is about 117 added lines and no version change to anything that already existed. It was resolved `--offline` from the local registry. Until it is committed, any `--locked` run of a tree without it fails. `deny.toml` sets `multiple-versions = "warn"`, so the second `rand` is a warning, not a ban. If the lead prefers no lock churn, the alternative is a hand-written Turtle reader in the tests, which I judged weaker evidence.
- Nothing needed from `stratum-node-core`, `-config` or `-store`; core's `MemberActionRequest`, `RemoveRequest`, the response types, `MemberView`, `ErrorCode` and the profile functions were sufficient as built.
- **Not mapped:** `pod_unavailable`, `lease_expired` and `controller_unavailable` still give exit 21 (unknown code), as before. The brief did not ask for them; adding them is a one-line change each if wanted.

## Unfinished

Nothing in scope. Not done, as instructed: `cargo package` or publishing (E3a.27's release step is the lead's), any end-to-end or host run, and any change outside this crate except the lock entries above.
