# External review, 12 December 2026: findings, fixes and open items

Two outside reviews of the Stratum source, run on 12 December 2026, with every finding checked against the code before it was accepted. This record says what was reviewed and by whom, how findings were handled, what each verified finding led to, what was refuted, and which limits the fixes leave standing. The fixes are in four pull requests: [#62](https://github.com/DreamLab-AI/stratum/pull/62) (documentation), [#63](https://github.com/DreamLab-AI/stratum/pull/63) (host scripts, units and CI), [#64](https://github.com/DreamLab-AI/stratum/pull/64) (controller, runner and store) and [#65](https://github.com/DreamLab-AI/stratum/pull/65) (network components and cryptography hygiene). #62, #63 and #64 are merged on `main`. **#65 was not merged when this record was drafted; every row that depends on it says so.** None of the four is in a release yet; they are planned for `0.1.0-alpha.22`.

## What was reviewed

The reviewers read the public export of the source tree at commit `e1db066b` on `main`, the alpha.21 development head before its release commits. The gap analysis also compared the documents with the alpha.21 release branch where the two differ. The reviewers had the export only: no credentials, no running node and no access to any host. Nothing was built or run for the review, so every behavioural statement in the raw reports, and in the checks below, comes from reading the code.

## Who reviewed

| Reviewer | Pass |
|---|---|
| Gemini 4 Neon | an adversarial security review (21 findings) and a gap analysis (documents against code, contracts against tests, supply chain; 69 items) |
| DeepSeek V4 Pro | an adversarial security review (6 findings) |
| GPT-6.3 Astra | planned as a third reviewer; **it could not be reached, so it contributed nothing** |

The two reviewers that ran are from different model families. They are the same kind of tool as the one used to write much of the code, so this was an outside read and not a substitute for a human audit or for host runs.

## How findings were handled

Each finding was checked by a separate pass that read the cited code and tried to confirm or refute it, without the reviewer's conclusion as a starting point. A finding is recorded below as **confirmed**, **partly confirmed** (with what held and what did not), **refuted** or **not a defect** (the behaviour is documented or intended). Severity is the checking pass's assessment, not the reviewer's. The passes also found three problems the reviewers had not reported, marked *adjacent* below. A fix is claimed only where it is in a merged diff with a test named; the test names come from the pull request and exist on `main`.

## Findings from the adversarial reviews

Twenty-nine entries: 21 from Neon, 6 from DeepSeek (DS) and 3 adjacent, with one pair merged because both reviewers reported the same fault. Neon's numbers are kept so the raw reports can be matched.

**By assessed severity:** high 3, medium 7, medium to low 2, low to medium 3, low 11, not a defect or refuted 3.
**By outcome:** fixed in merged pull requests 15, fixed in part by merged pull requests with the rest in the open #65 11, not a defect or refuted 3.

### High

| # | Finding | Verdict | Outcome and test |
|---|---|---|---|
| N1 | `stratum-host.sh` made a directory in a tenant-owned home as root, so a compromised tenant user could race it into a write elsewhere as root | confirmed; root reads of tenant files only a denial of service of the script | **Fixed in #63.** The directory is made and read as the tenant. `prepare_makes_tenant_bin_as_the_tenant_not_as_root`, `installed_tenant_file_is_hashed_as_the_tenant`, `a_differing_tenant_file_is_refused`, `tenant_files_are_read_bounded_and_as_the_tenant`, `no_root_write_or_read_under_a_daemon_user_home` (all fail on the code before the fix) |
| N2 | a suspended or removed member's interactive workspace worker survived enforcement and the proof was recorded anyway | confirmed | **Fixed in #64.** A failed owner stop is retried and not followed by a proving list, and a running workspace worker blocks the proof. `e3b_22_a_failed_owner_stop_is_retried_and_never_proven_while_a_workspace_worker_runs`, `e3b_22_a_restart_stops_a_removed_members_workspace_worker` |
| N14 | session attach and stream requests were not protected against replay, so a captured request could exhaust the ticket table | partly confirmed, worse than reported | **Fixed in #64.** Each request is single use by its event ID, a member holds at most four tickets, and a full table answers 429. `sessions_a_replayed_attach_or_stream_request_is_refused_and_costs_no_ticket`, `sessions_a_member_holds_at_most_four_tickets_and_the_oldest_is_evicted`, `sessions_attach_then_stream_upgrades_and_a_ticket_is_single_use_and_bound_to_its_member`. **Remains:** the ticket header is outside the signed request, so the protection rests on the event ID being single use |

### Medium

| # | Finding | Verdict | Outcome and test |
|---|---|---|---|
| N7 | a finished release or wipe operation ID was bound to the slot and not the member, so a reused ID could skip a wipe and answer 200 | confirmed | **Fixed in #64.** The ID is bound to slot and member, and a finished release is answered from the store. `e3b_38_an_operation_id_finished_for_one_members_slot_is_a_conflict_for_the_next_member`, `e3b_29_a_release_that_finished_for_this_members_slot_is_answered_from_the_store` |
| N8 | workspace workers were not verified after start, and reuse did not compare image or limits (8.1, 8.2); socket directories mounted read-write (8.3) | 8.1 confirmed, 8.2 partly, 8.3 not exploitable as shipped | **Fixed in #64 for 8.1 and 8.2:** a new worker's cgroup limits are read back, a mismatch removes it and refuses the ensure, and reuse needs the same image and limits. `a_workspace_worker_whose_limits_were_not_applied_is_removed_and_refused`, `a_workspace_worker_of_another_image_or_other_limits_is_replaced`. **Remains:** 8.3 was left alone, and a worker that already exists is not read back until it is recreated |
| A | the egress proxy exited on any `accept()` error and had no connection cap or idle timeout | new, confirmed | **In #65 (open):** transient accept errors back off, 1024-connection cap, 60 s idle timeout; unit tests in `crates/stratum-egress/src/proxy.rs` |
| B | the sidecar relay and the federation relay spun on `accept()` errors | new, confirmed | **In #65 (open):** accept backoff in both relays; the backoff paths have no test |
| N11, DS1 | the sidecar relay had unbounded connections and threads and ran as root with the full capability set | partly: unbounded work real, "thousands of threads" overstated (about 1024) | **Unit hardening fixed in #63** (capability bounding set, file, task and memory limits, no core files; host run pending). **Code in #65 (open):** bounded connections, idle timeout, capped Docker read; six tests in `stratum_sidecar_relay.rs` |
| N4 | IPv6 LAN egress literals dropped usage rows, so the daily byte quota and the `egress.used` audit were bypassed | confirmed (off by default) | **Fixed in #64.** `usage_row` keeps canonical LAN literals. `sj123_a_report_is_kept_only_in_the_grammar_the_store_keeps` (extended) |
| adjacent to N16 | any key that can publish to the relay could add a permanent audit row per wrap through an unknown peer | new, confirmed | **Fixed in #64.** Rejections are tallied per sender, one record a minute with a count, 64 senders tracked and the rest together. `fed_rejections_are_one_record_per_sender_a_minute_carrying_a_count`, `one_record_a_minute_per_sender_and_a_cap_on_distinct_senders`. **Remains:** the tally bounds the rate of audit growth, not its total size |

### Medium to low

| # | Finding | Verdict | Outcome and test |
|---|---|---|---|
| N3 | an IPv4-mapped IPv6 address bypassed the external host-address refusal; an empty list left external egress unprotected | the mapped bypass confirmed; the empty list is documented behaviour and not a defect | **In #65 (open):** the classifier and the gateway refuse mapped addresses. `sj175_*` in `tests/jobs.rs`, `sj171_host_address_in_range_is_refused` (extended) |
| N6 | the model gateway's output budget could be bypassed through the `max_tokens` and `max_completion_tokens` mismatch and a zero limit | confirmed; reach depends on the upstream | **In #65 (open):** the validated limit goes in the route's own field and a zero limit is refused. `a_limit_in_the_field_the_route_does_not_use_moves_to_the_one_it_does` and neighbours |

### Low to medium

| # | Finding | Verdict | Outcome and test |
|---|---|---|---|
| N5 | the workspace egress proxy allowed domain fronting, host-IP access, search-domain hijack and local descriptor exhaustion | partly: only the missing caps and timeouts are a defect; the rest is hardening that was not promised or is documented | **Caps and timeouts in #65 (open)**, with the absolute DNS name; the rest is not changed |
| N10 | the MCP hub runs children as root, has no core-file limit and no idle default on shared `per_connection` servers | partly: a root child is a documented foot-gun; the missing idle default is a real cross-member denial of service | **Core files off in #63. Idle timeout of 900 s in #65 (open)**, with a test in `config.rs`. **Remains:** a root child is documented, not changed |
| N20 | the federation relay could be exhausted by a huge frame, many connections or unbounded subscriptions | partly: buffer exhaustion **refuted**; no handshake timeout, connection cap or subscription cap confirmed | **In #65 (open):** handshake timeout, caps, bounded queue, pings; eight tests in `stratum-federation/src/relay.rs` |

### Low

| # | Finding | Verdict | Outcome and test |
|---|---|---|---|
| N13 | secret set and delete changed the signer before checking installation state or the operation ID | partly | **Fixed in #64** by a pre-check before the signer is asked: `sj63_the_precheck_finds_replays_conflicts_and_refusals_before_the_signer_and_writes_nothing` (store level only). **Remains:** a suspend race, with a benign outcome, was not changed |
| N12 | release and wipe could race an in-flight slot reservation | partly | **Fixed in #64:** `e3b_38_f12_a_release_is_refused_while_a_reservation_of_the_slot_is_out` |
| N9 | a client that did not read could hold up live session revocation | partly: the mechanism is real, "blocks revocation" overstated | **Fixed in #64:** writes to the client are bounded at 10 s. `sessions_a_revocation_is_not_held_behind_a_client_that_does_not_read` |
| N17 | a future-dated pod write could be replayed after a gate restart | confirmed in the gate's logic | **In #65 (open):** mutations dated more than 5 s ahead are refused, and for 65 s after a start those dated before start plus 5 s. Boundary tests in `decisions.rs`. **Remains:** a backwards clock step across a restart widens the window, and is documented in the gate's crate page |
| N15 | future-dated federation wraps bypassed inbox deduplication | partly: the arithmetic is right, the field and the attacker are not | **Fixed in #64.** Wraps dated more than 10 minutes ahead are refused unread. `fed_a_wrap_dated_ahead_of_the_clock_is_refused_unread` |
| N16 | withdrawn and outbound-only federation peers stayed subscribed and could flood the signer | partly: still subscribed confirmed; signer saturation **refuted** | **Fixed in #64:** only trusted peers that may send stay subscribed. `only_trusted_peers_that_may_send_are_subscribed` |
| N19 | the memory server defaulted to a world-writable socket, read lines without a bound and could panic on split UTF-8 | partly: bounds and the panic confirmed (the panic needs the operator's embedding endpoint); socket mode not a defect in the shipped layout | **Provisioning script fixed in #63** (a failed REVOKE now stops it): `a_failed_revoke_stops_the_script_` and neighbours in `stratum-memory-provision-test.sh`. **Server in #65 (open):** byte-level decoding, timeouts, response and line caps, connection cap |
| N21 | the Dockerfiles ran `cargo install` before the pinned `.crate` checksum was checked | partly: the ordering is real, the index checksum already covers tampering in transit | **Fixed in #63** in three images; **not built in the review environment**, so CI and a host build are the test |
| DS2 | the telemetry unit runs as root unless a drop-in is added | confirmed (a documented install step) | **Hardened in #63** (no core files, no setuid, personality locked, kernel modules and logs protected). **Remains:** it still runs as root without the drop-in, because refusing that would break nodes without it |
| DS3 | the sidecar relay checked a PID and then entered its network namespace (time of check to time of use) | confirmed, theoretical | **In #65 (open):** the namespace descriptor is opened before the cgroup check |
| DS4 | the workspace egress proxy unit runs as `nobody` with a world-writable socket | partly: the socket mode is intended and documented; sharing `nobody` is a minor gap | **Unit and installer fixed in #63:** a dedicated `stratum-egress` account, created, kept or refused by `stratum-instance egress install` and checked by `egress check`. `egress_unit_install_dry_run` and four further cases. An install on `nobody` keeps running until the installer is run again |

### Not a defect, or refuted

| # | Finding | Verdict |
|---|---|---|
| N18 | the gateway's key-leak scrubber could be bypassed and `count_tokens` is unmetered | not a defect: both are documented limits (two documentation nits) |
| DS5 | signer sockets have no peer-credential check | not a defect: a user-ID check cannot tell the callers apart, and isolation is by mount topology, as documented |
| DS6 | the `egress-jobs` runtime user | refuted |

## Findings from the gap analysis

Sixty-nine items, in two reports, grouped below by what was done about them. The checking pass confirmed most and refuted two outright (a project-mounts roadmap box said to contradict its evidence, and an integer underflow in a JSON helper that nothing can reach); it also found sub-claims wrong inside items it otherwise confirmed.

| Group | Outcome |
|---|---|
| Contract cases that cite the wrong text or test (SJ103, SJ102, SJ2, H8, WS51, E3b.38) | **Fixed in #62** (the contract rows now name tests that exist) |
| Documents that disagree with the code (crate pages, rustdoc, routes, flags, exit tables, schema numbers, stale "not run" banners, cross-document contradictions) | **Fixed in #62.** A check of relative Markdown links found 63 missing targets before and none after |
| Roadmap boxes ticked beyond their evidence (guided setup, public origin, Step 4e, profile card) | **Fixed in #62:** the guided-setup box is unticked and the other three carry "not run on a host" notes that link the evidence |
| Code and test gaps (host-address environment handling, NIP-44 vectors and the hand-written SHA-1, write ceiling, session attach and revocation tests, proxy and relay tests, `agy` projection check) | Merged: environment handling and `provisioned` release test (#64), session tests (#64). **In #65 (open):** SHA-1 replaced by the RustCrypto crate, official NIP-44 v2 vectors added (all pass unmodified, so no defect), 50 MiB write ceiling, proxy and relay tests, `agy` path check |
| Panics and unbounded reads in the memory server and sidecar relay | **In #65 (open)** |
| Provisioning and attach scripts that hide failures | **Fixed in #63** (REVOKE failure stops provisioning; a failed skills projection is reported on stderr, without a test) |
| Supply chain and CI (`.crate` check order, mutable action tags, shellcheck scope, deny ignore date, lock refresh guard) | **Fixed in #63** (full-commit action pins, whole-`deploy/` shellcheck, review-by date on the deny ignore, wider `refresh-lock.sh` checks) |
| Release hygiene (alpha.20 and alpha.21 version mismatch) | a mid-release state, closed by the alpha.21 release commits |

## Gap-analysis items without a merged fix

These were verified as real or partly real. Each is now tracked in an issue, or was fixed in a merged change.

- **Logging of SQLite write errors in the sidecar poll and controller (5.7): fixed in #64.** The silent `let _ =` discards in `federation.rs`, `api/sessions.rs` and `api/members.rs` now go through `note_store_error` in `server.rs`, which logs at warn and names the operation. The "tight loop" claim was wrong, as the checking pass found. The unit test `note_store_error_tests` pins the helper's return value; it does not assert that the warning is logged.
- Federation transport negative tests (7.3) and no browser or WebAssembly tests (7.8): [#70](https://github.com/DreamLab-AI/stratum/issues/70).
- Unpinned apt packages and PATH-copied harness binaries (8.4), the unhardened database service (8.8), `scripts/build-web.sh` outside the shellcheck glob, no workflow linter and no CI check on the `deny.toml` review-by date: [#71](https://github.com/DreamLab-AI/stratum/issues/71).
- A release step that builds the harness image on a plain host (8.1): existing issues [#47](https://github.com/DreamLab-AI/stratum/issues/47) and [#59](https://github.com/DreamLab-AI/stratum/issues/59).
- Gateway state directory mode 0755 (7.7) and the `stratum application egress` help text (2.12): [#72](https://github.com/DreamLab-AI/stratum/issues/72).
- `stratum-hub` is published to crates.io only at `0.1.0-alpha.11`, so its install line says `--version <version>`: [#73](https://github.com/DreamLab-AI/stratum/issues/73).

## Limits the second-round reviews left standing

Each fix pull request was itself reviewed a second time before merge. These limits were found there and stay. The design questions behind the first, second, fifth and sixth are tracked in [#74](https://github.com/DreamLab-AI/stratum/issues/74); the clock-step limit is documented in the gate's crate page, and a related scheduler case is [#46](https://github.com/DreamLab-AI/stratum/issues/46):

- Connection caps in the egress proxy and the relays bound total use per instance, not one member's or one peer's share (#65 review).
- The audit log's total size is unbounded; the federation rejection tally bounds only the rate (#64 review).
- A backwards clock step across a gate restart widens the window the finding-17 rule closes (#65 re-review; documented).
- The session ticket header is outside the signed request (finding 14 above).
- When the runner's buffer overflows, the bridge ends without an end-of-stream frame (#64 review).
- A workspace worker that already exists keeps its limits until it is recreated; only new workers are read back (finding 8 above).
- A drifted workspace worker is recreated at its member's next attach, which ends its tmux sessions once; the #64 review asked for a pre-upgrade check on any node with a worker that must be kept.

## What has not been done

The fixes have been tested in the repository's own suites and in CI. Nothing in them has been run on a host: the relay unit's capability set, the egress proxy's new account and the new Dockerfiles are untested outside CI, and the checks above came from reading code. Some tests named here were not run locally because they need the pinned pod server; CI installs it. The raw reviewer reports and the checking notes are working papers and are not published.
