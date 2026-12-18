# Step 4f, slice 4a: IANA time zones for calendar schedules

**Status: released in `0.1.0-alpha.19`; SJ211 is armed on one host and not run ([record](../evidence/step-4f/alpha19-host-run.md#sj211-time-zones-armed-and-not-run)).** This is the time-zone half of the last slice of [Step 4f](../design/roadmap.md). The rest of slice 4 (the LAN class, re-consent, the server-name check and the actuation class) is a separate change with its own contract; it was split off because it changes the consent terms, and this does not. The contract was written before the code; every case below names the test that checks it, and each test exists. SJ211 is a host case and is **not claimed**: two installations are armed for the real changes of 2027-03-14 and 2027-04-03, and the node's own preview of their next runs matched the instants SJ202 and SJ203 state, which is a preview and not the case.

Numbering: slices 1 to 3 hold SJ1 to SJ126 (`step-4f.md`); the other half of slice 4 starts at SJ127; this half is SJ200 to SJ218 (SJ212 to SJ216 were added when an independent review found the first gap search too slow and too narrow).

"Checked by" names the layer first. **unit** names the crate; **store** is an acceptance test of `stratum-store`; **controller** is an integration test of one controller; **client** is a test of `stratum-node-cli` against its stand-in gate; **host** needs the target host and is **not claimed**.

## Scope

A calendar schedule may be read in an IANA time zone. Until now the wire carried `tz` and accepted only `UTC` (`step-4f.md`, "Time zones"); slice 1 said zones could "arrive without a shape change", and they do: no schema change (`installation.schedule_tz` has existed since schema 7, and defaulted to `UTC`), no change to the period number (still the UTC minute of the occurrence), no change to the controller's scheduler (it asks the schedule for the next occurrence and does not care how it is found).

## The rules, stated once

A schedule's five fields are read as the **wall clock of the zone**. Two things about wall clocks need a rule:

| Case | Rule |
|---|---|
| **A time that does not exist** (the hour skipped when clocks go forward; `02:30` on the night New York moves to summer time) | It runs **once, at the instant the clocks change**. Every occurrence in the skipped hour collapses into that one instant, so `*/10 2 * * *` runs once that night, not six times |
| **A time that happens twice** (the hour repeated when clocks go back; `01:30` on the night New York moves to winter time) | It runs **once, at the earlier instant**. The second pass of the hour has no occurrence: `*/30 * * * *` has none between 05:30Z and 07:00Z that night |

Under these rules the instant of a local time never decreases as the local time rises. That is what lets the search find the first occurrence after an instant by walking local times upwards, and it is why two occurrences can never share a UTC minute (the period key, SJ205).

**The zone database is bundled** (the `jiff-tzdb` crate, compiled in). A container without `/usr/share/zoneinfo` evaluates a schedule as the host does, and a node and its client agree because they carry the same data. The system database is never read. A zone is accepted only in the **canonical spelling of a name the database lists** (`Europe/London`; not `europe/london`, `posix/Europe/London`, `right/…`, `localtime`, a path, or a fixed offset such as `UTC+1`).

## Cases

| # | Expectation | Checked by |
|---|---|---|
| SJ200 | A zone is `UTC` or the canonical name of a zone in the bundled database, at most 64 bytes of letters, digits, `/`, `_`, `+` and `-`. Anything else, including a different case, a `posix/` or `right/` prefix, an unlisted name, a path and an offset, is refused with the rule `time_zone` before the text is read. The wire form is `{"cron":…,"tz":"Europe/London"}`; `tz` absent reads `UTC`; the zone is part of a schedule's equality and hash (the same fields in two zones are two schedules); a wire form with an unlisted zone does not deserialise | unit (node-core, `tests/calendar_zones.rs`): `sj200_a_zone_is_a_canonical_name_of_the_bundled_database_and_nothing_else`, `sj200_the_zone_is_on_the_wire_in_equality_and_in_the_hash`; `src/zone.rs`: `only_the_canonical_spelling_of_a_listed_name_is_accepted`; `tests/calendar.rs`: `sj2_a_time_zone_the_database_does_not_list_is_refused_by_its_own_rule` |
| SJ201 | `next_after` and `latest_at_or_before` read the fields as the zone's wall clock: 06:30 in London is 05:30Z in July and 06:30Z in December; 06:30 in Kolkata (UTC+05:30 all year) is 01:00Z; the day of week is the zone's (00:30 Monday in Kolkata is 19:00Z Sunday) | unit: `sj201_a_schedule_follows_the_wall_clock_through_summer_time` |
| SJ202 | A time in the hour skipped when clocks go forward runs once, at the change: `30 2 * * *` in New York on 2026-03-08 runs at 07:00Z, and the nights either side at 02:30 local; `*/10 2 * * *` has exactly one occurrence that night. The occurrence is found from either side (`latest_at_or_before` at and one second before the change). Samoa's skipped day (2011-12-30) is the same rule at 24 hours | unit: `sj202_a_time_that_does_not_exist_runs_once_at_the_change`, `sj207_a_skipped_day_and_a_half_hour_change_are_handled`; `src/zone.rs`: `a_time_in_the_skipped_hour_runs_at_the_change_and_a_repeated_one_at_the_earlier_instant` |
| SJ203 | A time that happens twice runs once, at the earlier instant: `30 1 * * *` in New York on 2026-11-01 runs at 05:30Z and not at 06:30Z; `*/30 * * * *` has occurrences at 05:00Z and 05:30Z and next at 07:00Z | unit: `sj203_a_time_that_happens_twice_runs_once_at_the_earlier_instant` |
| SJ204 | `next_after` and `latest_at_or_before` agree **minute by minute** for twelve hours either side of each of: both New York changes, London's, Lord Howe's (a 30-minute change) and Samoa's skipped day, for schedules that put occurrences on both sides of the change; the sequence increases strictly, every occurrence is a whole minute, and `occurrences_between` counts what walking finds | unit: `sj204_next_after_and_latest_at_or_before_agree_minute_by_minute` |
| SJ205 | No two occurrences share a UTC minute (the period key), including `* * * * *` across both changes | unit: `sj205_period_numbers_are_unique_across_a_clock_change` |
| SJ206 | The smallest gap, `min_gap_from(now)`, covers every clock change **from `now` until 2100**, not only the fields: `0,58 1,3 * * *` is 58 minutes apart on the fields but **120 s** apart on the night New York goes forward, so it is refused below a floor of 300 s; in UTC it is 3 480 s. A schedule far from a change is unaffected (`*/5` is 300 s; `30 6 * * *` is 82 800 s in London because of the short day, 86 400 s in Kolkata). Only a pair of occurrences that straddles a change can be closer than the fields say, so for each change `c` the search takes `p`, the latest occurrence before `c`, the next `n`, and the one after, and compares `n − p` and `n2 − n`; a pair whose first occurrence is not after `now` can never both run and is left out. The answer says which change set it (`MinGap::clock_change`). `min_gap_secs()` (no argument) is the fields alone and is what UTC gives | unit (node-core, `tests/calendar_zones.rs`): `sj206_the_smallest_gap_covers_the_night_the_clocks_change`; `src/calendar.rs`: `the_search_over_changes_equals_the_exhaustive_walk_for_sparse_schedules`, `the_search_over_changes_equals_the_exhaustive_walk_around_each_change`, `the_search_over_changes_is_bounded_in_cost` |
| SJ212 | The pair that straddles a change is found whatever the distance between occurrences: `0 9 * * 0` in London is 604 800 s on the fields and **601 200 s** across the March change, in New York likewise, and 603 000 s in Lord Howe (a 30-minute change). A window of two days around each change missed this | unit: `sj212_a_weekly_schedule_loses_the_hour_across_a_change` |
| SJ213 | The changes that ended before the request do not count: `*/5 * * * *` is 300 s in Hebron, Gaza and St John's from 2026 (their changes of 2000 to 2011 fell at instants that are not on a five-minute mark) and 60 s asked from 2000 | unit: `sj213_the_clock_changes_that_ended_before_the_request_do_not_count` |
| SJ214 | A pair whose first occurrence is not after the request is not counted: asked at 06:58Z on 2026-03-08, `0,58 1,3 * * *` in New York is 120 s apart on the next year's night (the 2026 pair cannot both run), and asked a second earlier it is that night's | unit: `sj214_a_pair_of_which_the_first_has_passed_is_not_counted` |
| SJ215 | A refusal that is only because of a clock change names the zone, the gap and the change (`ScheduleTooFrequent` carries `zone` and `clock_change`; the 409 text says "only on the night America/New_York's clocks change (about …)"); the same fields in a zone that never changes are accepted; nothing is written | store: `sj215_a_refusal_for_a_clock_change_names_the_zone_and_the_change`; controller: `sj215_a_refusal_for_a_clock_change_says_so` |
| SJ216 | `app schedule set` without `--tz` keeps the zone the installation has: the client reads it (`GET` of the installation) and sends it, because the wire reads an absent `tz` as `UTC` and cannot say "the zone in force"; `--tz UTC` resets it; the preview always names the zone and the retry hint always carries `--tz`. An installation with no calendar schedule is sent as UTC and the node refuses it as before (`schedule_fixed`, exit 58). The node is unchanged | client: `sj216_set_without_tz_keeps_the_zone_and_tz_utc_resets_it` |
| SJ207 | A skipped day and a half-hour change are handled by the same rules (see SJ202, SJ204) | unit: `sj207_a_skipped_day_and_a_half_hour_change_are_handled` |
| SJ208 | `--tz <zone>` (with `--calendar`; alone is a usage error) reads the fields in the zone: the preview names it (`schedule: … (Europe/London)`), the create request carries it, the repeat command printed for a retry carries it (`--tz "Europe/London"`), a zone the database does not list is exit 64 and sends nothing, and the printed statement says what a clock change does. `app schedule set` takes `--tz` too | client: `sj208_tz_names_the_zone_in_the_preview_and_the_request_and_a_bad_zone_sends_nothing`, `sj33_the_help_texts_say_utc_at_most_the_latest_missed_run_and_never_two_runs_at_once` |
| SJ209 | The zone is stored with the schedule (`installation.schedule_tz`), read back with it, is what the calendar pass reads the fields in (06:30 in Kolkata makes a job at 01:00Z; its period is that UTC minute), is recorded in `installation.created` (`schedule_tz`) and in `installation.schedule_changed` (`old_tz`, `new_tz`); a change of zone alone is a change of schedule (revision raised); pause and resume keep the zone; an installation without a calendar has `UTC` | store: `sj209_the_zone_is_stored_read_by_the_pass_and_changed_with_the_schedule` |
| SJ210 | Through the routes: an install in a zone is shown with it in the view and the list, `…/schedule` `set` changes it, a zone the database does not list is 400 on both routes and a refused change writes nothing | controller: `sj210_a_schedule_in_a_zone_is_stored_shown_and_changed_by_the_route`, `sj6_an_install_with_a_schedule_stores_and_shows_it_and_an_interval_beside_it_is_400` |
| SJ211 | **Host, armed, not run (not claimed).** A calendar installation in a zone with summer time, left running across a real clock change on the host, makes its jobs at the instants SJ202 and SJ203 state | host |

### Changes to earlier contracts

- **SJ2** (`step-4f.md`): a zone other than `UTC` is no longer refused; one the database does not list still is, by the same rule `time_zone`. The test is renamed `sj2_a_time_zone_the_database_does_not_list_…`.
- **SJ6** (controller): the case "a time zone other than UTC" is now "a zone the database does not list".
- **SJ33** and the statement every schedule prints: the text says UTC unless `--tz` (and that `set` keeps the zone it has), and what a clock change does. The help of `app schedule set` no longer says "read in UTC": it says the zone is kept unless `--tz` is given. The CLI's README and help say the same.
- **"Time zones" in the slice-1 table** and the guide's "UTC only": replaced by this slice.

## Trust

Nothing here widens what a job or a member may do: a zone changes *when* an occurrence falls, and every other limit (the floor, no overlap, per-member limits, the missed-run rule) applies to the occurrences as before. The one place a zone could weaken a limit is the **floor**, because a clock change can bring two occurrences closer than the fields say: SJ206 closes that by computing the smallest gap over the real instants of every clock change from the request until 2100.

## Known limits

- **The repeated hour has no second pass.** A schedule such as `*/30 * * * *` has no occurrence for the 60 minutes after the clocks go back: ninety minutes pass between two runs once a year. This is the rule (a time runs once, at the earlier instant), not an accident.
- **The floor is checked at the schedule's creation**, against the database this build carries. A later build with a changed rule for a zone (a government moves its change) can bring two occurrences of an existing schedule closer than the floor; the one-job-at-a-time rule and the per-member limits still hold, so the effect is one extra run. Existing schedules are not re-checked, as when the node's floor is raised.
- **The database's age.** The bundled data is the release of `jiff-tzdb` in `Cargo.lock`. A node and its client built from different locks can disagree about a zone whose rules changed between them; the node's answer is the one that runs. A zone name that a later release removes (the IANA database keeps names as links, and `jiff-tzdb` keeps them) would make a stored schedule fail to read (`corrupt schedule_cron`); the behaviour of the scheduler on that error is not tested here. None is known.
- **Occurrences before 1970-01-02 in a zone west of UTC** are not generated (the engine counts from the epoch); nothing is scheduled then.
- **Names, not abbreviations.** `EST`, `PST8PDT` and the like are not accepted unless the database lists them as zones; a fixed offset is not a zone here.
- **A floor of a day or more refuses daily schedules in a zone with summer time**: `0 9 * * *` in London is 82 800 s apart on the night clocks go forward, which is less than 86 400. That is arithmetic, and the refusal now says it is the night the clocks change; it is not rounded in the member's favour.
- **The floor is checked at set time, from that moment.** Changes before the request cannot bring two future occurrences closer, so they are not read (a schedule is not refused for a clock change of 2010). An installation persists, and nothing re-checks it as time passes: the later window is a subset of the one checked, so it stays valid, except where a later build carries a changed rule (above).
- **The horizon, 2100.** After the last explicit transition the database repeats a rule whose dates depend only on the weekday a year starts on and on leap years; every such year type occurs well before 2100, so a later year cannot be closer than one inside the span. This holds while no zone lists explicit transitions after about 2072; Morocco's list runs to 2087 and its rule after that has no summer time. It is argued here, not tested for a future database.
- **The end of year 9999.** The library's range ends at 9999-12-30T22:00Z, so the last 26 hours of year 9999 have no occurrence in any named zone (UTC has them). Nothing is scheduled then.
- **Links are accepted as spelt.** `US/Eastern` and `America/New_York` are two names, so two schedules by equality and hash, though they run alike; the name is stored as given. "Canonical" means the exact spelling of a listed name, not "not a link".
- **Rolling back loses the zone.** Time zones change no schema, but `0.1.0-alpha.19` also moves the store to schema 10 (slice 4b), which `0.1.0-alpha.18` refuses to open. A rollback is therefore a restore of the backup taken before the upgrade, and a zone set after the upgrade is lost with it. An older build that did open a file with a stored zone would read every calendar schedule in UTC and not read `schedule_tz`: a zoned schedule then runs an hour off in summer, with no error. Before any rollback, set zoned schedules to UTC times or pause them; the upgrade notes in `docs/guides/scheduled-jobs.md` say so.
- **The web bundle** does not read zones: it shows the node's `tz` as text. If a later change parses a zoned schedule in the browser, the bundled database (hundreds of kilobytes) enters the wasm, which has a budget of 512 000 bytes.
- **Cost.** `min_gap_from` does a few occurrence searches per change (at most 208 changes from 2026 to 2100, in Asia/Hebron and Asia/Gaza; about 150 in New York), whatever the schedule's rate; a sparse schedule costs more per search, because the day-by-day scan runs further. Measured in a release build, best of five, from 2026-01-01: `0 0 29 2 *` (the sparsest the grammar allows) **8.1 ms in Asia/Hebron and Asia/Gaza, the worst found**, and 6.2 ms in America/New_York; `59 23 31 12 *` 2.9 ms and `0 9 * * 0` 1.7 ms in Asia/Hebron; `* * * * *` and `0,58 1,3 * * *` about 0.12 ms. An independent review swept all 599 zones with 11 schedules and found the same worst (8.5 ms), and about 3 ms for the other once-a-year schedules. The walk it replaced took 1.7 to 2.6 s for `* * * * *`. The search runs **last** in both store routes, after the replay, existence, owner, state, `schedule_fixed`, application, member-limit and hourly-limit refusals (SJ218), and the hourly-limit read, so a request that is refused cheaply never pays for it; only a request that gets that far does, and one that is accepted counts against the hourly change limit. It runs inside the store's write transaction (the cheap checks it follows are reads in that transaction; a read-only pre-check outside it was not added, to keep one code path), and under the controller's `core` lock, which the store sits behind in any case: at most about 8.5 ms of search holds the one writer. A schedule refused on the floor is still not counted against the member's hourly change limit; the gate's per-member request rate bounds it.

## Dependency

`jiff` 1.1.1 (by the author of `regex` and `ripgrep`; the most active zone-aware date library in the ecosystem; licence `Unlicense OR MIT`) with `default-features = false` and `std` and `tzdb-bundle-always` only: no system database, no `Timestamp::now`, no `tz-system`. It adds `jiff-core`, `jiff-static` (a proc-macro crate that is in the lock because the crate lists it as optional; it is not built), `jiff-tzdb` (the data, `Unlicense OR MIT`), `portable-atomic` and `portable-atomic-util`. `cargo deny check advisories bans licenses sources` passes with no new ignore. The WebAssembly bundle does not use zones, and the unused database is dropped by the linker: `stratum_web_bg.wasm` is 490 357 bytes after `wasm-opt`, against 490 306 before and a budget of 512 000. Cargo.lock also moves `tempfile` from `getrandom` 0.3.4 to 0.4.3, which is the resolver's choice when the new crates were added and not a change to a dependency by hand; both versions were already in the lock.

## Mutation pass

16 mutations of the enforcement points, each made by hand through `4f-zones-mutate.py`, the named test run, the source restored. **All 16 are noticed.** What the first run found: the check that rejected a `posix/` or `right/` prefix by name was **dead code** (the database lookup already refuses those names, and `sj200` passes without it), so it was deleted, not tested; the check that began the search one second before the current minute was equivalent code (the occurrence in that minute always maps to the instant given or earlier), so it was simplified, and the one case it did serve (the epoch's own minute west of UTC) now has a test; and one mutation made a test loop for ever and grow its memory, which is how a mutated `next_after` that returns the instant it was given is noticed (the script now kills a test after 120 s and reaps it).

| # | Mutation | Noticed by |
|---|---|---|
| Z01 | A name in another spelling is accepted | `sj200_a_zone_is_a_canonical_name…` |
| Z03 | A repeated time takes the later instant | `sj203_…` |
| Z04 | A skipped time runs shifted forward, not at the change | `sj202_…` |
| Z05 | The ceiling for `latest_at_or_before` ignores the clock set back | `sj204_…` |
| Z06 | `next_after` may return the instant it was given | `sj207_…` (and a hang in the walk) |
| Z07 | `latest_at_or_before` excludes the instant it was given | `sj201_…` |
| Z08 | The smallest gap ignores the clock changes | `sj206_…` |
| Z09 | The epoch's own local minute is not a candidate | `sj207_the_first_local_minute_of_1970…` |
| Z10 | The wire form writes `UTC` whatever the zone | `sj200_the_zone_is_on_the_wire…` |
| Z11 | Equality ignores the zone | `sj200_the_zone_is_on_the_wire…` |
| Z12 | The zone of a new installation is not stored | `sj209_…` |
| Z13 | A change of schedule keeps the old zone | `sj209_…` |
| Z14 | The stored text is read in UTC | `sj209_…` |
| Z15 | The controller's view says `UTC` | `sj210_…` |
| Z16 | `--tz` is not applied | `sj208_…` |
| Z17 | The repeat command leaves the zone out | `sj208_…` |

### Mutations of the fixes after review

Made by hand, the named test run, the source restored.

| # | Mutation | Noticed by |
|---|---|---|
| Z18 | The pair after a collapse into the change (`n2 − n`) is not compared | the two `the_search_over_changes_equals_the_exhaustive_walk_…` tests (first case: `30 1 * * *` in Apia from 2000) |
| Z19 | A pair that begins before the request is counted | `sj214_…` |
| Z20 | The search starts at 2000, not at the request | **not noticed, and equivalent**: the pair filter of Z19 already leaves out every pair before the request, so the start only bounds the cost (a change of 2005 is not walked). Kept for that |
| Z21 | `schedule set` without `--tz` sends `UTC` | `sj216_…` |
| Z22 | The refusal does not name the change | `sj215_…` (store) |
| Z23 | The refusal names the change although the fields alone are below the floor | `sj215_…` (store, the hourly-floor case) |
| Z24 | The pair after a collapse counts when it begins at the request time (`n >= now`, not `n > now`) | `sj217_a_request_exactly_at_a_clock_change…` (the review's mutant T1: `calendar_zones` passed 36/17/13 with it before the test) |
| Z25 | The floor is checked before the replay, existence, owner and `schedule_fixed` refusals (an early `check_calendar`) | `sj218_the_gap_search_runs_after_the_cheap_refusals` |
| Z26 | The hourly change limit is read after the gap search | `sj218_…`, the over-limit case |

SJ218 does **not** notice a search that is merely computed early and checked late, which is what `4f35f13c` did: that code already returned the cheap error, and the test passes on it (checked). What was wrong there was the cost, and a timing assertion would be flaky in CI, so the order of the *work* is shown by the code (the search sits last in both routes, with the hourly-limit read above it) and by Z25 and Z26, which pin the order of the *errors*.

The first draft of the equivalence test used the old two-day walk as its oracle and would have disagreed with the new search exactly where the new search is right (the weekly case); the oracle is a walk over every occurrence of the span instead.
