# Step 4f, slice 4a: IANA time zones for calendar schedules

**Status: built, not released, not run on a host.** This is the time-zone half of the last slice of [Step 4f](../design/roadmap.md). The rest of slice 4 (the LAN class, re-consent, the server-name check and the actuation class) is a separate change with its own contract; it was split off because it changes the consent terms, and this does not. The contract was written before the code; every case below names the test that checks it, and each test exists. SJ211 is a host case and is **not claimed**.

Numbering: slices 1 to 3 hold SJ1 to SJ126 (`step-4f.md`); the other half of slice 4 starts at SJ127; this half is SJ200 to SJ211.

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
| SJ206 | `min_gap_secs` covers the clock changes of 2000 to 2099, not only the fields: `0,58 1,3 * * *` is 58 minutes apart on the fields but **120 s** apart on the night New York goes forward, so it is refused below a floor of 300 s; in UTC it is 3 480 s. A schedule far from a change is unaffected (`*/5` is 300 s; `30 6 * * *` is 82 800 s in London because of the short day, 86 400 s in Kolkata) | unit: `sj206_the_smallest_gap_covers_the_night_the_clocks_change` |
| SJ207 | A skipped day and a half-hour change are handled by the same rules (see SJ202, SJ204) | unit: `sj207_a_skipped_day_and_a_half_hour_change_are_handled` |
| SJ208 | `--tz <zone>` (with `--calendar`; alone is a usage error) reads the fields in the zone: the preview names it (`schedule: … (Europe/London)`), the create request carries it, the repeat command printed for a retry carries it (`--tz "Europe/London"`), a zone the database does not list is exit 64 and sends nothing, and the printed statement says what a clock change does. `app schedule set` takes `--tz` too | client: `sj208_tz_names_the_zone_in_the_preview_and_the_request_and_a_bad_zone_sends_nothing`, `sj33_the_help_texts_say_utc_at_most_the_latest_missed_run_and_never_two_runs_at_once` |
| SJ209 | The zone is stored with the schedule (`installation.schedule_tz`), read back with it, is what the calendar pass reads the fields in (06:30 in Kolkata makes a job at 01:00Z; its period is that UTC minute), is recorded in `installation.created` (`schedule_tz`) and in `installation.schedule_changed` (`old_tz`, `new_tz`); a change of zone alone is a change of schedule (revision raised); pause and resume keep the zone; an installation without a calendar has `UTC` | store: `sj209_the_zone_is_stored_read_by_the_pass_and_changed_with_the_schedule` |
| SJ210 | Through the routes: an install in a zone is shown with it in the view and the list, `…/schedule` `set` changes it, a zone the database does not list is 400 on both routes and a refused change writes nothing | controller: `sj210_a_schedule_in_a_zone_is_stored_shown_and_changed_by_the_route`, `sj6_an_install_with_a_schedule_stores_and_shows_it_and_an_interval_beside_it_is_400` |
| SJ211 | **Host, not claimed.** A calendar installation in a zone with summer time, left running across a real clock change on the host, makes its jobs at the instants SJ202 and SJ203 state | host |

### Changes to earlier contracts

- **SJ2** (`step-4f.md`): a zone other than `UTC` is no longer refused; one the database does not list still is, by the same rule `time_zone`. The test is renamed `sj2_a_time_zone_the_database_does_not_list_…`.
- **SJ6** (controller): the case "a time zone other than UTC" is now "a zone the database does not list".
- **SJ33** and the statement every schedule prints: the text says UTC unless `--tz`, and what a clock change does. The CLI's README and help say the same.
- **"Time zones" in the slice-1 table** and the guide's "UTC only": replaced by this slice.

## Trust

Nothing here widens what a job or a member may do: a zone changes *when* an occurrence falls, and every other limit (the floor, no overlap, per-member limits, the missed-run rule) applies to the occurrences as before. The one place a zone could weaken a limit is the **floor**, because a clock change can bring two occurrences closer than the fields say: SJ206 closes that by computing the smallest gap over the real instants of every clock change from 2000 to 2099.

## Known limits

- **The repeated hour has no second pass.** A schedule such as `*/30 * * * *` has no occurrence for the 60 minutes after the clocks go back: ninety minutes pass between two runs once a year. This is the rule (a time runs once, at the earlier instant), not an accident.
- **The floor is checked at the schedule's creation**, against the database this build carries. A later build with a changed rule for a zone (a government moves its change) can bring two occurrences of an existing schedule closer than the floor; the one-job-at-a-time rule and the per-member limits still hold, so the effect is one extra run. Existing schedules are not re-checked, as when the node's floor is raised.
- **The database's age.** The bundled data is the release of `jiff-tzdb` in `Cargo.lock`. A node and its client built from different locks can disagree about a zone whose rules changed between them; the node's answer is the one that runs. A zone name that a later release removes (the IANA database keeps names as links, and `jiff-tzdb` keeps them) would make a stored schedule fail to read (`corrupt schedule_cron`); the behaviour of the scheduler on that error is not tested here. None is known.
- **Occurrences before 1970-01-02 in a zone west of UTC** are not generated (the engine counts from the epoch); nothing is scheduled then.
- **Names, not abbreviations.** `EST`, `PST8PDT` and the like are not accepted unless the database lists them as zones; a fixed offset is not a zone here.
- **Cost.** `min_gap_secs` in a zone with clock changes scans about 200 changes of two days each; it runs once per create or schedule change and not in the scheduler's tick. The cost has not been measured in a release build; in a debug build the whole of `calendar_zones.rs` runs in about a second.

## Dependency

`jiff` 1.1.1 (by the author of `regex` and `ripgrep`; the most active zone-aware date library in the ecosystem; licence `Unlicense OR MIT`) with `default-features = false` and `std` and `tzdb-bundle-always` only: no system database, no `Timestamp::now`, no `tz-system`. It adds `jiff-core`, `jiff-static` (a proc-macro crate that is in the lock because the crate lists it as optional; it is not built), `jiff-tzdb` (the data, `Unlicense OR MIT`), `portable-atomic` and `portable-atomic-util`. `cargo deny check advisories bans licenses sources` passes with no new ignore. The WebAssembly bundle does not use zones, and the unused database is dropped by the linker: `stratum_web_bg.wasm` is 490 361 bytes after `wasm-opt`, against 490 306 before and a budget of 512 000.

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
