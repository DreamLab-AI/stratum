# Scheduled jobs: running an application on a calendar

A member can install an application to run at stated times: every day at 06:30, every five minutes, on the first of the month. The node makes one job for each time, runs at most the latest one it missed, never runs two jobs of one installation at once, and shares its job slots between members.

**Status: released in `0.1.0-alpha.13`; run on a host in part** ([record](evidence/step-4/step-4f-slice-1-host-run.md)). This is the first slice of [Step 4f](design/roadmap.md). An upgrade in place, an hour of two members' five-minute schedules, downtime and a suspension have been run on a real node; three members sharing two job slots and a clock set back are checked only by automated tests. The [contract](expectations/step-4f.md) lists every case. Secrets and network egress for jobs are later slices and are not built.

## What a schedule is, and what it is not

- **Five cron fields, read in UTC.** `minute hour day-of-month month day-of-week`. Each field is `*`, a number, a list `a,b`, a range `a-b`, or a step `*/n` or `a-b/n`. Day of week is 0 to 6, and Sunday is 0.
- **UTC only.** A schedule does not follow local or summer time. Where clocks change, a job set for 06:30 UTC runs an hour off local time for half the year. Time zones are a later slice.
- **Narrower than cron, on purpose.** Refused: month and weekday names, `@daily` and the other macros, a sixth field, `L`, `W`, `#`, `?`, and 7 for Sunday. Also refused: a schedule that restricts both day-of-month and day-of-week. Cron runs such a line when *either* matches, which surprises people; here one of the two must be `*`. A schedule with no possible date, such as 30 February, is refused too. The client tells you which rule a line broke, before anything is sent.
- **At most the latest missed run.** If the node was down, or you were suspended, across several scheduled times, one run is made up: the latest. The others are counted in one audit record and never run. With `--missed skip`, even that one is dropped if it is more than 300 seconds old.
- **Never two runs at once.** While a job of an installation is waiting or running, the next scheduled time does not start another, and makes no job to wait behind it. When the job ends, the rule above applies to whatever was missed meanwhile. The next job also waits until the node has seen the previous job's container stopped. This holds for an installation on an interval (`--schedule <secs>`) as for one on a calendar: a run that takes longer than its interval runs back to back and misses periods; it does not build a queue.
- **A floor.** Two runs of one schedule must be at least 300 seconds apart, counted at their closest: `59,0 * * * *` is 60 seconds apart across the hour, and is refused. The node's administrator and the application's author can each ask for more.
- **One kind for life.** An installation is manual, on an interval (`--schedule <secs>`), or on a calendar (`--calendar`). It cannot be moved from one to another; install the application again.

## For a member

### Installing on a calendar

```sh
stratum app install 0123456789abcdef0123456789abcdef --calendar "30 6 * * 1-5" \
    --origin https://stratum.example --connect 127.0.0.1:7461
```

Before it asks, the client prints the schedule, its next three runs in UTC, the missed-run rule, and the three things a crontab line does not say by itself: times are UTC, at most the latest missed run is made up, and there are never two runs at once. Then it shows the ACL changes as every install does.

`--missed run-latest` (the default) makes up the latest missed run however late. `--missed skip` makes no run more than 300 seconds late: use it for anything that must not act on stale time, such as a job that switches something. An application's author can require `skip`; installing it without `--missed` then takes `skip`, and `--missed run-latest` is refused.

What can be refused, and what it means:

| Exit | Server code | Meaning |
|---|---|---|
| 64 | (nothing sent) | The schedule breaks the grammar; the message names the rule. Also `--schedule` with `--calendar`, and `--missed` without `--calendar`. |
| 58 | `schedule_too_frequent` | The schedule's closest two runs are nearer than this node or this application allows. The message gives both figures. |
| 58 | `schedule_fixed` | The application allows only `--missed skip`, and no interval. |
| 59 | `member_limit` | You already hold the most installations the node allows a member, counting those waiting for consent. Withdraw one, or ask the administrator. |

Nothing was stored in any of these cases.

### Looking, changing, pausing

```sh
stratum app schedule <installation> show
stratum app schedule <installation> set --calendar "0 */6 * * *" [--missed run-latest|skip]
stratum app schedule <installation> pause
stratum app schedule <installation> resume
```

`show` prints the schedule, the missed-run rule, whether it is paused, its revision and its next three runs in UTC. `stratum app show` and `stratum app list` show the schedule too, and `stratum app jobs` shows the time each job was scheduled for.

Every change starts the schedule again from the node's time: nothing that fell earlier runs, and nothing is run to make up for a pause. A job already made is left alone. Each change is recorded in the node's audit log with the old and the new text.

An installation's schedule takes ten changes in an hour, counted from the first. One more is refused (exit 27, `rate_limited`); the message says when the next is accepted.

`pause` stops scheduled runs until `resume`. A manual run still works while paused.

Changing the schedule of an installation that has none (one made manual or on an interval) is exit 58, `schedule_fixed`.

### Running now

```sh
stratum app run <installation>            # a calendar installation: the current minute
stratum app run <installation> --period 7 # any installation: the period you name
```

A calendar installation's periods are minutes since the Unix epoch, so it needs no `--period`. A run in the very minute of a scheduled run answers with that run's job rather than making a second. A run while another job of the installation is waiting or running is refused (exit 14, `conflict`), whatever the installation's schedule: never two at once, and nothing queued behind the one in progress. Naming a period that already has a job answers with that job. A job that failed an attempt and waits for its next one (30 seconds, then 120) still counts as waiting. A manual or interval installation must name its period, as before.

### What a job is told

A job reads its period from its environment, as before:

| Variable | For a scheduled calendar job |
|---|---|
| `STRATUM_PERIOD` | The scheduled time in whole minutes since the Unix epoch |
| `STRATUM_PERIOD_END` | The scheduled time, in seconds since the epoch |
| `STRATUM_PERIOD_START` | The scheduled time before it, under the schedule now in force |

For a run made up after downtime, these are the bounds of the one occurrence that runs, not of everything missed. An application that must cover a gap should work from what it finds in the pod, not from the bounds.

### After a suspension or a restore

- **Suspended, then resumed.** No job is made while you are suspended. At resume, the latest scheduled time that passed is run once (or not at all under `skip`, if it is more than 300 seconds old), and the rest are counted in one audit record. The job is made by the resume itself.
- **After the node is restored from a backup.** Each installation's key is disabled until you run `stratum app resume <installation>`, as before. A calendar schedule makes no job meanwhile, and at the resume it starts from that moment: nothing earlier runs, whatever the policy.

### On the web page

The front page shows a calendar schedule as its own text with its zone, for example `30 6 * * 1-5 (UTC)`, with `never run late` for the `skip` policy and `paused` while paused. It does not change schedules; use `stratum app schedule`.

## For an application's author

A manifest may bound the schedule a member chooses:

```json
"schedule": { "min_interval_secs": 3600, "missed": "skip" }
```

- `min_interval_secs` (300 to 31,536,000): the smallest gap between two runs the application accepts. A member's schedule that runs more often is refused.
- `missed`: only `"skip"` is accepted. It means the application must never run late: a member may install it only with the `skip` policy, and not on an interval, which always makes up its latest missed period.

Both are optional, and so is `schedule`. A manifest without it is byte for byte what it was before this step. A node older than this step refuses a manifest that carries it.

The member chooses the schedule, not the author: when a report runs is the member's decision. A new manifest is a new application.

## For the administrator

### The three limits

All three are in `stratum.toml`, apply without a restart, and are public (they change the node's public configuration hash).

| Setting | Default | What it bounds |
|---|---|---|
| `limits.installations_per_tenant` | 16 | Installations one member may hold that are active or waiting for consent. Lowering it takes nothing away: a member above it keeps what they have and cannot add. |
| `limits.job_min_interval_secs` | 300 | The smallest gap between two scheduled runs of one installation, checked at install and at a schedule change, for an interval as for a calendar. Raising it changes no existing installation. |
| `runner.max_concurrent_jobs_per_tenant` | 2 | Job containers one member may have running at once. |

`runner.max_concurrent_jobs` (default 4) still bounds the node as a whole.

```sh
stratum config apply --set limits.job_min_interval_secs=900 --yes
```

### How slots are shared

When a slot is free, the node claims for the member with the fewest running jobs first, whichever job is older, and one member's second job waits behind every other member's first. No member holds more than `runner.max_concurrent_jobs_per_tenant`, and no installation holds more than one. Setting the per-member limit at or above `runner.max_concurrent_jobs` lets one member fill the node.

**Raise `runner.max_concurrent_jobs` before opening the node to more than a few members.** At the defaults there are four slots. A full node shows as jobs that stay `pending`; under the `skip` policy they become `skipped` with the outcome `late` after 300 seconds. That figure is the design's, not a measurement: how a real node behaves at the defaults has not been run.

### What changes for installations already there

- Two jobs of one installation no longer run together, and a member holds at most two running jobs by default. Before this step one member could hold every slot. This applies to interval and manual installations too.
- An interval installation makes no job while one of its jobs is waiting or running. Before, it made one for every period and they ran side by side. If its runs take longer than its interval, it now runs back to back and misses the periods in between; look for `schedule.missed` with the reason `overlap`.
- Periods an interval installation misses are counted in one `schedule.missed` record. Before, each became a `skipped` job. The `skipped` jobs already in the store stay.
- A manual run is refused while a job of the installation is waiting or running.
- Every installation keeps its interval and its periods.

### If the node's clock is stepped

A clock set back by up to 300 seconds leaves a schedule idle until the clock catches up; nothing runs twice. A clock that was ahead by more than that and is then corrected would have left each calendar schedule waiting for the time it had reached: the node sets such a schedule to the current time, writes `schedule.cursor_reset` and a warning in the controller's log, and the schedule runs from its next time. A run made while the clock was ahead is not made again when that time really comes. An interval installation is treated the same way, with a warning in the log and no record.

### What the audit log holds

| Record | When |
|---|---|
| `installation.schedule_changed` | A member set, paused or resumed a schedule: the old and new text, the policy, paused or not |
| `schedule.missed` | Scheduled times passed without a job: the first, the last, the count (to 1,000, then `more`) and the reason: `downtime`, `overlap`, `suspended` or `key_disabled`. One record however many passed. For an interval installation it also names `first_period` and `last_period`, and a suspension reads as `downtime` |
| `schedule.cursor_reset` | A calendar schedule had reached a time more than 300 seconds ahead of the clock, which was stepped: `from` and `to` |
| `job.created` | Now carries `scheduled_for` for a scheduled calendar job |
| `job.skipped` with `outcome: late` | A `skip` job waited more than 300 seconds for a slot |

A request that is refused writes nothing.

The worst case one member can impose at the defaults is 16 installations every 300 seconds: 4,608 runs a day, each writing four or five audit records. That is arithmetic. Whether the audit log bears it on a real node has not been measured.

### Upgrading

See [the deployment notes](../deploy/README.md). The store moves to schema 7, one way: take a backup first.
