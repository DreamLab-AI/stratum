# Step 4f expectations, slice 1: calendar schedules and fair limits

Roadmap: [Step 4f](../design/roadmap.md) ("Calendar schedules, signer-held secrets released per lease, and network egress to destinations the administrator approves per application (LAN and external separately, both off by default), for every member"). Source decisions: D05, D12 and D15 item 4 ("Scheduled autonomous work is a job under Step 4f, never a workspace daemon") in [ADR](../design/ADR.md); the execution rule and the audit exclusions in [DDD](../design/DDD.md); and the [Step 3b contract](step-3b.md), which this slice changes in the places listed under [Changes to earlier contracts](#changes-to-earlier-contracts). Guide: [scheduled jobs](../scheduled-jobs.md).

## Status of this contract

Revision 1 (8 December 2026), written with the build of slice 1. It describes what the code does; where the code and the design note it was built from differ, the code is described and the difference is listed under [Where this differs from the design](#where-this-differs-from-the-design).

**Slice 1 is built and has not been run on a host.** Every case marked **host** below is *not run*. No figure for delay, load or audit growth is claimed anywhere in this document.

Step 4f has four slices. This contract covers the first. Secrets (slice 2), external egress (slice 3), and LAN egress, time zones and the rest (slice 4) are not built, and nothing here is evidence for them.

How each case is checked:

- **unit** names the crate: `cargo test -p <crate>`.
- **store** is `cargo test -p stratum-store --test acceptance schedules::` (and `migration_v7::` for SJ29): the store's own transitions against a real SQLite file.
- **tests** is `cargo test -p stratum-controller --test step4f`: a real `stratumd` on its own runtime with pods and work, the in-process signer, the stand-in pod server, the scripted runner on `runner.sock` and the scripted proxy on `proxy.sock`, and the controller's manual clock. Installs, consents, runs and schedule changes go through the tenant routes.
- **gate** is `cargo test -p stratum-gate --test gate tenant::`.
- **client** is `cargo test -p stratum-node-cli --test schedule`, against the client's stand-in gate.
- **review** is read, not executed.
- **host** needs the target host. None has been run.

## What this slice delivers, and what it leaves out

A member installs an application to run on a calendar: five cron fields, read in UTC. The node keeps a cursor per installation, makes at most one job per occurrence, makes up at most the latest occurrence it missed, never runs two jobs of one installation at once, and shares the node's job slots between members. The member can change, pause and resume the schedule. An application's manifest can say how often is too often and that it must never run late. Three settings bound what one member can take.

Left out, with the reason:

| Left out | Why |
|---|---|
| Time zones | UTC only. A job set for 06:30 runs an hour off local time for half the year where summer time applies. The wire carries `tz`, which accepts only `UTC`, so zones can arrive without a shape change (slice 4). |
| Secrets and egress | Slices 2 and 3. Schema 7 creates their columns and tables, empty; no code reads or writes them (SJ29). |
| Running every missed occurrence | Refused by design: a burst after downtime. At most the latest runs. |
| Changing an interval installation to a calendar one | An installation is manual, on an interval, or on a calendar for life. Install again. |
| A count of long-pending jobs in readiness | The design suggested readiness count `pending` jobs older than 300 s. Not built; `job.skipped` with outcome `late` and the job list are what show a full node. |
| Any measured figure | The worst case one member can impose at defaults is 16 installations every 300 s, 4,608 runs a day. That is arithmetic. Whether the audit log bears it is SJ36, not run. |

## Terms

- **Calendar schedule**: `minute hour day-of-month month day-of-week`, each field `*`, a number, a list `a,b`, a range `a-b`, or a step `*/n` or `a-b/n`. Day of week is 0 to 6, Sunday 0.
- **Occurrence**: a whole minute, in UTC, that every field matches.
- **Period** of a calendar job: its occurrence in whole minutes since the Unix epoch. `STRATUM_PERIOD` is that number.
- **Cursor**: per installation, the last occurrence the node considered, or the moment the schedule last started from (consent, a schedule change, a resume).
- **Missed-run policy**: `run_latest` (the default: the latest missed occurrence runs once, however late) or `skip` (it runs only if at most 300 s old).
- **Smallest gap**: the smallest distance between two occurrences of a schedule, midnight and month ends included.
- **Current lease**: a lease that is `claimed` or `started`.

## Grammar and manifest

| # | Expectation | Checked by |
|---|---|---|
| SJ1 | A five-field schedule of `*`, numbers, lists, ranges and steps parses; its text form round-trips. Whitespace between fields is collapsed to single spaces and the text is otherwise kept as written. On the wire it is `{"cron":"…","tz":"UTC"}`. | unit (node-core, `tests/calendar.rs`): `sj1_every_form_of_the_grammar_parses_and_its_text_round_trips`, `sj1_whitespace_is_collapsed_and_the_wire_form_round_trips`, `sj1_the_missed_policy_has_two_names_and_run_latest_is_the_default` |
| SJ2 | Refused, each with its own rule name: names (`name`), an `@` macro (`macro`), four or six fields (`field_count`), `L` (`last_day`), `W` (`nearest_weekday`), `#` (`nth_weekday`), `?` (`question_mark`), 7 as a weekday (`sunday_seven`), a value out of range or a step larger than its field (`out_of_range`), a step of 0 (`zero_step`), a reversed range (`reversed_range`), both day-of-month and day-of-week restricted (`both_days`), a schedule with no possible date (`no_possible_date`), a `tz` other than `UTC` (`time_zone`), a text over 256 bytes (`too_long`), and anything else outside the grammar, a step on a single number included (`syntax`). A refusal names the field and never echoes the text. | unit (node-core): `sj2_each_refusal_has_its_own_rule`, `sj2_a_time_zone_other_than_utc_is_refused_by_its_own_rule`, `sj2_a_refusal_names_its_field_and_a_stable_rule_name_and_echoes_nothing` |
| SJ3 | `latest_at_or_before` and `next_after` are right across a month end, 29 February (2096 to 2104 included), a year end and a weekday-only schedule; for any time `t`, `latest_at_or_before(next_after(t))` is `next_after(t)`. Both agree with a slow oracle that shares no code with the crate, over generated schedules and times. A time after the year 9999 has no occurrence. | unit (node-core): `sj3_occurrences_are_right_across_a_month_end`, `sj3_occurrences_are_right_on_29_february`, `sj3_occurrences_are_right_across_a_year_end`, `sj3_occurrences_are_right_for_a_weekday_only_schedule`, `sj3_the_edges_of_time_have_no_occurrence`, `sj3_the_period_of_an_occurrence_is_its_minute_since_the_epoch`; property tests `sj3_latest_of_next_is_next_and_both_agree_with_the_oracle`, `sj3_occurrences_between_agrees_with_stepping` |
| SJ4 | `min_gap_secs` is the smallest distance between two occurrences, midnight and month ends included; `*/5 * * * *` is 300 and `59,0 * * * *` is 60. | unit (node-core): `sj4_min_gap_is_the_smallest_distance_between_two_occurrences`; property test `sj4_min_gap_is_never_above_an_observed_gap_and_is_reached` |
| SJ5 | A manifest may carry `schedule.min_interval_secs` (300 to 31,536,000) and `schedule.missed` (`skip` only); a manifest without `schedule` validates and serialises exactly as at `0.1.0-alpha.12`. | unit (node-core, `tests/manifest.rs`): `sj5_a_manifest_without_schedule_serialises_as_at_alpha_12` (the pinned bytes were also produced by the alpha.12 crate, built from `2f5663a`, by hand), `sj5_a_manifest_may_carry_a_floor_and_forbid_late_runs`, `sj5_schedule_refusals_name_their_rule_and_member` |

## Installing and changing

| # | Expectation | Checked by |
|---|---|---|
| SJ6 | An install with `schedule` stores the text, `schedule_secs` 0 and the policy, and the view shows them (`schedule: {cron, tz, missed, paused, rev}`); `schedule_secs` above 0 together with `schedule` is 400 and writes nothing. So is `missed` without `schedule`, and a schedule the parser refuses. An interval or manual installation's view has no `schedule` member. | tests: `routes::sj6_an_install_with_a_schedule_stores_and_shows_it_and_an_interval_beside_it_is_400`; store: `schedules::sj6_a_calendar_install_stores_the_text_the_policy_and_no_interval`; unit (node-core, `tests/installations.rs`): `sj6_calendar_members_extend_the_tenant_bodies_without_moving_the_old_ones` |
| SJ7 | A schedule whose smallest gap is below the largest of 300 s, `limits.job_min_interval_secs` and the manifest's floor is 409 `schedule_too_frequent`, at install and at a schedule change, and for an interval (`schedule_secs`) as for a calendar. Raising the node's floor later changes no existing installation. | tests: `routes::sj7_a_schedule_below_the_floor_is_409_and_a_raised_floor_changes_no_installation`; store: `schedules::sj7_a_schedule_below_the_floor_is_refused_and_a_raised_floor_is_not_retroactive` |
| SJ8 | `skip` is always accepted; `run_latest` is 409 `schedule_fixed` where the manifest says `skip`, and so is an interval, which always makes up its latest missed period. A policy left out is `run_latest`, or `skip` where the manifest allows nothing else. | tests: `routes::sj8_skip_is_always_accepted_and_run_latest_is_409_where_the_manifest_says_skip`; store: `schedules::sj8_skip_is_always_accepted_and_a_manifest_that_says_skip_fixes_the_policy` |
| SJ9 | `POST /api/v1/installations/<id>/schedule` by the owner sets, pauses or resumes; each raises `schedule_rev`, sets the cursor to the node's time and writes one `installation.schedule_changed` with the old and new text, the policy and whether it is paused. Another member is 404, a suspended owner 403 `suspended`, a request naming another node 403, a resend returns the stored answer, and an installation without a calendar schedule (interval or manual) is 409 `schedule_fixed`. `schedule` is required with `set` and refused otherwise (400). | tests: `routes::sj9_the_owner_sets_pauses_and_resumes_and_everyone_else_is_refused`; store: `schedules::sj9_the_owner_sets_pauses_and_resumes_and_every_change_is_recorded` |
| SJ10 | With `limits.installations_per_tenant` at its default of 16, a member's 17th installation (counting `pending_consent` and `active`) is 409 `member_limit` and writes nothing; withdrawn and removed ones do not count; a member already above a lowered limit keeps theirs and cannot add; another member's count is their own. | store: `schedules::sj10_the_installation_past_the_limit_is_refused_and_ended_ones_do_not_count` (the 17th, at the default); tests: `routes::sj10_the_installation_past_the_limit_is_409_member_limit` (the route, its code and the limit lowered to 2 on a running node) |
| SJ11 | The gate forwards `POST /api/v1/installations/<id>/schedule` under its existing rule, target and body as sent, with no change to `stratum-gate`'s source. | gate: `tenant::sj11_the_schedule_route_is_forwarded_under_the_existing_tenant_rule` |

## The scheduler

| # | Expectation | Checked by |
|---|---|---|
| SJ12 | When an occurrence passes, one job is made with period equal to the occurrence in minutes since the epoch and `scheduled_for` set; `job.created` carries `scheduled_for`; its container's `STRATUM_PERIOD_END` is the occurrence and `STRATUM_PERIOD_START` the one before. | tests: `scheduler::sj12_sj13_an_occurrence_makes_one_job_whose_container_gets_its_bounds_and_never_a_second`; store: `schedules::sj12_an_occurrence_makes_one_job_with_its_minute_as_the_period` |
| SJ13 | An occurrence never yields two jobs: on later passes, across a restart, and with the clock set back past it and forward again. Where a member's `run` already made the job of that minute, the scheduler makes none. | tests: the same test as SJ12; store: `schedules::sj13_an_occurrence_never_yields_two_jobs` |
| SJ14 | With several occurrences passed and `run_latest`, exactly one job is made, for the latest, and one `schedule.missed` record carries the first, the last, the count and the reason `downtime`; no row exists for a passed-over occurrence. Over 1,000 the count is 1,000 with `more`. | tests: `scheduler::sj14_sj15_after_downtime_run_latest_runs_the_latest_once_and_skip_runs_nothing_stale` (the controller stopped across four occurrences); store: `schedules::sj14_run_latest_makes_one_job_for_the_latest_and_one_record_for_the_rest`, `schedules::sj14_over_a_thousand_missed_occurrences_are_counted_to_the_cap_and_marked_more`, `schedules::sj14_exactly_a_thousand_missed_occurrences_are_not_marked_more`; unit (node-core): `sj14_occurrences_between_counts_to_the_cap_and_then_says_more` |
| SJ15 | With `skip`, a latest occurrence more than 300 s old makes no job; the cursor still moves and the record is written. One exactly 300 s old runs. | tests: the same test as SJ14; store: `schedules::sj15_skip_runs_nothing_stale_but_still_moves_the_cursor_and_records` |
| SJ16 | With `skip`, a job not claimed within 300 s of `scheduled_for` becomes `skipped` with outcome `late`, with no lease and no container; the claim refuses such a job in its own transaction. A job claimed in time that waits for a retry is left alone. | tests: `scheduler::sj16_a_skip_job_not_claimed_within_300_s_is_skipped_late_with_no_lease_and_no_container`; store: `schedules::sj16_a_skip_job_not_claimed_in_time_is_skipped_late_without_a_lease` |
| SJ17 | While a job of an installation is `pending` or `running`, no further job of it is made and the cursor does not move; when it ends, SJ14 or SJ15 applies with the reason `overlap`. | tests: `scheduler::sj17_occurrences_behind_a_job_in_progress_make_no_job_and_are_then_recorded_as_overlap`; store: `schedules::sj17_occurrences_wait_behind_a_job_in_progress_and_are_recorded_as_overlap` |
| SJ18 | An installation never has two current leases, whatever made the jobs (calendar, interval or `run`); the claim refuses in its own transaction, and the list of jobs to claim leaves out an installation that holds one. | store: `schedules::sj18_an_installation_never_has_two_current_leases`; tests: `scheduler::sj18_sj19_sj20_claims_are_one_per_installation_capped_per_member_and_fewest_leases_first` |
| SJ19 | A member holds at most `runner.max_concurrent_jobs_per_tenant` current leases (default 2), counted in the claim transaction beside the node's count, which is checked first. | store: `schedules::sj19_a_member_holds_at_most_the_per_member_number_of_current_leases`; tests: the same test as SJ18 |
| SJ20 | With one slot free and eligible jobs of two members, the member with fewer current leases is claimed first, whichever job is older; and one member's second job waits behind every other member's first. | tests: the same test as SJ18; store: `schedules::sj20_the_member_with_fewer_current_leases_is_claimed_for_first` |
| SJ21 | While the owner is suspended no occurrence is considered; after resume, SJ14 or SJ15 applies once with the reason `suspended`. | tests: `scheduler::sj21_a_suspended_owners_schedule_is_caught_up_once_after_resume`; store: `schedules::sj21_a_suspension_is_caught_up_once_with_the_reason_suspended`, `schedules::sj21_a_suspension_with_no_occurrence_writes_no_record` |
| SJ22 | While the installation's key is disabled no calendar job is made; the owner's `resume` after a restore sets the cursor to that moment, writes one `schedule.missed` with the reason `key_disabled` when occurrences fell meanwhile, and nothing earlier runs, whatever the policy. | tests: `scheduler::sj22_a_key_disabled_by_a_restore_makes_no_job_and_resume_starts_the_schedule_from_now`; store: `schedules::sj22_a_disabled_key_makes_no_calendar_job_and_resume_starts_from_now` |
| SJ23 | A withdrawn or removed installation, and one whose application is disabled, has no further occurrence; one whose application is merely withdrawn continues. | tests: `scheduler::sj23_ended_installations_stop_and_a_withdrawn_applications_installation_continues`; store: `schedules::sj23_ended_installations_have_no_further_occurrence_and_a_withdrawn_application_continues` |
| SJ24 | A paused schedule makes no job; `run` still works; resuming runs nothing that fell during the pause, and writes no `schedule.missed`. | tests: `scheduler::sj24_a_paused_schedule_makes_no_job_run_still_works_and_resuming_runs_nothing_from_the_pause`; store: `schedules::sj24_a_paused_schedule_makes_no_job_and_resuming_runs_nothing_from_the_pause` |
| SJ25 | `run` on a calendar installation without `period` uses the current minute; in the minute of a scheduled occurrence it returns that job; while another job is `pending` or `running` it is 409 `conflict` and writes nothing. A manual or interval installation must name its period (400 without). | tests: `routes::sj25_run_without_a_period_is_the_current_minute_of_a_calendar_installation`; store: `schedules::sj25_run_returns_the_occurrences_job_and_is_refused_while_a_job_is_in_progress`; client: `sj25_app_run_without_a_period_sends_none` |
| SJ26 | Interval and manual installations schedule exactly as before: the Step 3b scheduler tests (E3b.19, E3b.20) pass unchanged, except where SJ18 and SJ19 forbid two leases at once. | the existing tests (`cargo test -p stratum-controller --test step3b2`, `cargo test -p stratum-store --test acceptance jobs::`); review of each one changed, listed under [Changes to earlier contracts](#changes-to-earlier-contracts) |
| SJ27 | Every transition above writes its audit record in the transaction that makes it; a refused request writes none. | store: each `schedules::` test compares every table and the audit length around each refusal, and verifies the audit chain; tests: the `routes::` tests compare the audit length around each refusal |

## Configuration, store, client

| # | Expectation | Checked by |
|---|---|---|
| SJ28 | `limits.installations_per_tenant`, `limits.job_min_interval_secs` and `runner.max_concurrent_jobs_per_tenant` have schema entries, defaults (16, 300, 2), ranges (1 to 1,024; 300 to 31,536,000; 1 to 256) and the apply class `live`, appear in the schema `stratum config schema` prints, and take effect without a restart. | unit (node-config, `tests/validation.rs`): `sj28_the_fair_limits_have_schema_entries_defaults_ranges_and_a_live_class`; tests: `routes::sj7_…` (the floor), `routes::sj10_…` (the installation limit), `scheduler::sj18_sj19_sj20_…` (the per-member limit), each changed through `POST /api/v1/config/apply` on a running node |
| SJ29 | A `0.1.0-alpha.12` database opens at schema 7 in one transaction with one `store.migrated` record; every installation keeps its interval, has no calendar schedule and `run_latest`; the Step 4f tables exist and are empty; a migration that fails leaves the file at schema 6; a store refuses a file one schema newer than it knows, unchanged. | store: `migration_v7::sj29_an_alpha_12_database_opens_at_schema_7_and_keeps_every_installation`, `migration_v7::sj29_a_migration_that_fails_leaves_the_schema_6_file_as_it_was`, `migration_v7::sj29_a_file_one_schema_newer_is_refused_unchanged`. The fixture `tests/fixtures/step6.db` was written by the alpha.12 store built from `2f5663a`. **By hand, once:** that alpha.12 store, given the migrated file, answered `UnsupportedSchema { found: 7, supported: 6 }` for a read-write and a read-only open and left the file as it was. No automated test runs the alpha.12 binary. |
| SJ30 | A backup and restore keeps each schedule, policy, pause flag, revision and cursor. After the restore every key carries `restore`, so nothing is scheduled until each installation is resumed (SJ22). | tests: `scheduler::sj30_a_backup_and_restore_keeps_each_schedule_policy_and_pause_flag` (the harness of `e3b_18_a_restored_store_has_no_live_lease`) |
| SJ31 | `stratum app install --calendar` parses with the node's own parser, exits 64 on a refusal with nothing sent, and its preview prints the next three occurrences in UTC and the missed-run rule. `--schedule` with `--calendar` is exit 64, and so is `--missed` without `--calendar`. | client: `sj31_a_schedule_the_parser_refuses_is_exit_64_and_nothing_is_sent`, `sj31_the_install_preview_prints_the_next_three_runs_in_utc_and_the_missed_run_rule`, `sj31_a_policy_left_out_is_skip_where_the_application_allows_nothing_else` |
| SJ32 | `stratum app schedule <installation> show|set|pause|resume` send the route of SJ9, addressed to the node its admission notice names; exit 58 for `schedule_too_frequent` and `schedule_fixed`, 59 for `member_limit`. | client: `sj32_app_schedule_shows_sets_pauses_and_resumes_through_the_schedule_route`, `sj32_schedule_refusals_are_exit_58_and_the_member_limit_is_exit_59`; unit (node-cli): the doctests of `exit::SCHEDULE_REFUSED` and `exit::MEMBER_LIMIT` |
| SJ33 | The help texts say UTC, at most the latest missed run, and never two runs at once. | client: `sj33_the_help_texts_say_utc_at_most_the_latest_missed_run_and_never_two_runs_at_once` |
| SJ34 | The web front page shows a calendar schedule's text where it showed an interval. | unit (web-core): `format::tests::sj34_a_calendar_schedule_is_shown_as_its_own_text_where_an_interval_was`, `format::tests::sj34_the_text_comes_from_the_installation_view_as_the_node_sends_it`. The page's two uses of the text (`stratum-web/src/view.rs`) are read, not executed: review |

## On the host

**None of these has been run.**

| # | Expectation | Checked by |
|---|---|---|
| SJ35 | A running `0.1.0-alpha.12` node holding a scheduled interval installation is upgraded: it migrates, and that installation keeps running its periods. | host: not run |
| SJ36 | Two members each install the report application at `*/5 * * * *`. Over an hour each has 12 jobs at five-minute marks and none overlaps. The delay from `scheduled_for` to `lease.started` and the audit rows written are recorded; no figure is assumed. | host: not run |
| SJ37 | The controller is stopped across three occurrences and started: each installation runs once, for the latest, with one `schedule.missed`. | host: not run |
| SJ38 | Three members hold jobs that pause (the report application's test mode) with `runner.max_concurrent_jobs` 2: no member holds both slots while another waits. | host: not run |
| SJ39 | A member is suspended across two occurrences and resumed; the host clock is set back ten minutes: one catch-up run, nothing reruns. | host: not run |

## Where this differs from the design

| Design | Code | Why |
|---|---|---|
| On a member's resume "the missed-run rule runs once" | Two steps. The administrator's resume transaction counts the occurrences that will not run in one `schedule.missed` (reason `suspended`) and leaves the cursor just before the latest, or on it when it will not run; the scheduler's next pass makes the one job | The store draws no identifiers, and a job needs one. The outcome is the one the design states: one job at most, one record. If the controller stops between the two steps, the job is still made at the next start |
| "Key disabled after a restore: no job is made; reason `key_disabled`" | No record while the key is disabled; one `schedule.missed` with that reason at the owner's `resume`, when the cursor moves to that moment | A record needs a count, and the count is known when the wait ends |
| 409 `schedule_fixed` "for an interval installation" | Also for a manual installation, and at install for an interval where the manifest says `skip` | A manual installation's periods are numbers the member chose, which could collide with minute numbers later; and an interval always runs late, so it would walk round a manifest that forbids it |
| The floor is checked against "the schedule's smallest gap" | An interval's `schedule_secs` is checked against the node's and the manifest's floor too | Otherwise `--schedule` walks round the floor. At the defaults nothing changes: the interval's own minimum is already 300 s |
| `missed` at install | A policy left out is `skip` where the manifest says `skip`, not a refusal | The member asked for nothing the manifest forbids |
| No upper bound on `schedule.min_interval_secs` or `limits.job_min_interval_secs` | Both at most 31,536,000 s (365 days) | A floor no schedule can meet makes an application impossible to install; a yearly schedule's smallest gap is 365 days |
| "Claims are taken for the member with the fewest current leases first, then oldest job" | Each listed job takes a turn number: its owner's current leases plus its place among that owner's listed jobs. The list is ordered by turn, then age; only the oldest eligible job of an installation is listed; a job whose turn is past the per-member limit is left out | The design's ordering alone would give a member with ten waiting jobs every slot freed in one pass. The stated rule (SJ20) holds, and is checked |
| `run` while a job is pending or running "is 409" | 409 with the code `conflict` | No new code was called for; the client already maps `conflict` |
| A calendar schedule's canonical text | The text as the member wrote it, with whitespace collapsed; two schedules are equal when their texts are | A crontab line carried over is shown back as written |
| A step such as `*/90` in the minute field | Refused (`out_of_range`) | It matches only minute 0, which is never what was meant |
| The view | `schedule` is `{cron, tz, missed, paused, rev}` with `cron` and `tz` as text | A client older than a node with time zones can still show the schedule it cannot evaluate |
| A paused schedule that is paused again | Raises the revision and writes a record, as every change does | One rule for every change (SJ9) |
| "Readiness should count pending jobs older than 300 s" | Not built | Not in this contract; see [what is left out](#what-this-slice-delivers-and-what-it-leaves-out) |
| `STRATUM_PERIOD_START` of a member's `run` on a calendar installation | The latest occurrence before the minute run, under the schedule in force when the job is launched | The design gave the bounds of a scheduled job only |
| Schema 7 "one migration, carrying all of 4f" | As the design's SQL, unchanged. The columns `terms_sha256`, `egress_json`, `egress_external`, `egress_lan` and the tables `installation_secret`, `egress_usage`, `egress_day` are created and never touched. `schedule_tz` is written by its default alone | The design asks for one point of no rollback. **The later slices' tables are therefore not yet proven by any code**: the design says the host spike can still change schema 7 before it is released, and that remains true until a release carries it |

## Changes to earlier contracts

- **Step 3b, jobs (E3b.19, E3b.20).** Two jobs of one installation no longer run together. Before, the claim counted current leases for the whole node only, so two periods of one installation, or two `run`s, could hold leases at once. Now an installation holds one current lease, for every schedule kind and for manual runs. A second job of the installation stays `pending` until the first lease ends.
- **Step 3b, concurrency.** A member holds at most `runner.max_concurrent_jobs_per_tenant` current leases, 2 by default, where before one member could hold all `runner.max_concurrent_jobs` (4 by default). Jobs are claimed for the member with the fewest current leases first, where before they were claimed oldest first.
- **Step 3b, `POST /api/v1/installations`.** The body may carry `schedule` and `missed`. A member's installation past `limits.installations_per_tenant` is 409 `member_limit`; before there was no limit. An interval below `limits.job_min_interval_secs` is 409 `schedule_too_frequent`; at the default of 300 s nothing changes.
- **Step 3b, `POST …/run`.** `period` is optional for a calendar installation.
- **Step 3b, job outcomes.** `late` is a new outcome of a `skipped` job. A client from before this step cannot read a job list that holds one; only an installation made with `--missed skip` can produce it.
- **Step 3b, the manifest.** `schedule` is a new optional member. A `0.1.0-alpha.12` node refuses a manifest that carries it, as it refuses every unknown member.
- **The public configuration hash.** Three new public fields change the hash of every node's public configuration, the defaults included.

### Step 3b tests changed, and why

Each of these held two current leases of one installation, or more than two of one member, at once. What each one checks does not depend on that, so the second job was moved to a second installation, or the per-member limit raised, and nothing else was changed.

| Test | Change | Why |
|---|---|---|
| store `jobs::e3b_19_claim_guards_write_nothing` | The second job is on a second installation of the same owner | Its `LeaseExists` and `AtCapacity` checks claimed for a second job of the installation that already held a lease; the claim now answers `InstallationBusy` first |
| store `jobs::e3b_18_restore_expires_current_leases` | The second job is on a second installation | It needs two leases current at once to expire both |
| store `jobs::e3b_15_limits_not_applied_fails_the_attempt_with_its_own_outcome` | The third job is on a second installation | It holds a running job and a claimed one at once to compare their outcomes after a suspension |
| controller `work::e3b_19_max_concurrent_jobs_bounds_the_claims` | Five installations with one job each, and `runner.max_concurrent_jobs_per_tenant` raised to 8 | It ran five periods of one installation of one member to meet the node's bound of 4; one installation now holds one lease and one member two, so the node's bound was never met |
| store `memory::a_schema_5_file_migrates_through_6_and_reads_as_5_until_then` (Step 4e) | Renamed; expects the migration record's `to` to be the current schema, and takes the file back through schema 6 first | The test pinned `DB_SCHEMA_VERSION` to 6 |

No other Step 3b test was changed. The mechanical changes (a new field in a struct literal, a new argument) are not listed.
