---
name: hermes-scheduler
description: "Schedule one-off or recurring agent tasks as approved Stratum jobs. Review timing, investigate missed runs and pause or cancel scheduled work."
---

# Schedule a member application

Translate the requested outcome into a finite approved application with specific inputs, result location, limits and permissions. A natural-language request describes the desired outcome. Never forward a legacy prompt, working directory, model credentials or tool configuration as authority. An agent task needs an approved application with its own model grant. If no application fits, keep the task unscheduled and identify the missing capability.

## Review a transfer offline

This section is for jobs moved from the scheduler of the earlier Agentbox system; skip it for a new schedule. For existing jobs use a private snapshot of its jobs.json and the actual source time zone. Give the proposed activation instant with an explicit offset. Try the synthetic example from the skill directory.

```sh
stratum-schedule-review examples/jobs.json --zone UTC --at 2030-01-01T00:02:00Z
```

Three rows have matching next occurrences. The interval job would run two minutes earlier, at 00:30 and not 00:32. Discuss or correct every hold. Review application limits and late-run policy separately. Verify the last successful output, any pending lease, the destination and the next intended occurrence. Keep disabled jobs disabled. Reconcile missed work explicitly.

With schedule-review 0.2 or later, check the 400-day forecast. The default assumes each job completes immediately. Repeat with a plausible elapsed runtime in seconds, especially for interval jobs. Try this clock change example.

```sh
stratum-schedule-review examples/clock-change.json --zone Europe/London --at 2026-03-28T08:59:00Z --runtime-secs 90
```

All three first runs agree. The daily and interval jobs diverge on the next run. Only the cron job stays aligned. Ask the owner which timing to preserve when a future run changes. Treat unavailable or incomplete forecasts as holds. For an exhausted comparison budget, repeat with `--job ID` against the same snapshot and check the digest. Do not infer a match for missed work or variable runtimes.

Before switching writers, stop new source dispatch, drain outstanding work, revoke source write access and record a final snapshot with its hash. Rerun the check against that snapshot. Preserve outputs and application cursors separately. Check the destination cursor before enabling a single replacement. A timing report never authorises activation.

## Choose one schedule

The member runs these commands, with the signed Stratum member CLI on their own device and its normal connection options. Do not run them from a workspace, do not pass `--yes`, and do not install, change or withdraw a schedule on the member's behalf: give the member the exact command and the reviewed time and grants to check before they confirm. Substitute a reviewed application ID in `app`. Pick only one example.

- Weekdays at 09:00 London time use `stratum app install "$app" --calendar "0 9 * * 1-5" --tz Europe/London --missed skip`.
- Every 30 minutes on epoch boundaries use `stratum app install "$app" --schedule 1800`. This runs at the end of each interval and can catch up the latest elapsed interval.
- One future UTC minute uses `stratum app install "$app" --calendar "once 2030-01-01T02:00Z" --tz UTC --missed skip`. Both the CLI and controller must be `0.1.0-alpha.29` or later. Convert relative requests to an explicit future minute with the member. Never silently round a time.

Calendars default to UTC on installation. Choose `skip` when a run more than five minutes late should be discarded. Choose `run-latest` only when a single late result remains useful. Finish consent before the due time. A calendar change starts from the node’s current time and leaves already created jobs alone.

## Verify and manage

These too are commands the member runs on their own device: give them to the member and run none of them yourself, above all not `pause`, `resume`, `set` or `withdraw`. Set `id` to the installation ID from the signed response.

```sh
stratum app schedule "$id" show
stratum app jobs "$id"
```

For a calendar use `stratum app schedule "$id" pause` or `resume`. To replace a calendar use `stratum app schedule "$id" set --calendar "0 6 * * *" --tz UTC --missed skip`. Interval installations need a new installation to change timing. Reconcile pending work before replacement.

Check the scheduled minute, job ID, result hash and intended pod resource. A completed one-off retains grants and supports manual runs. Withdraw with `stratum app withdraw "$id"` after checking the result and confirming removal is intended. During recovery, check the existing job by period before retrying. Never replay uncertain external effects under a fresh ID.

## Review a supervised crontab

Use schedule-review 0.3 or later. On a trusted host, use the SHA-256 from the
specific worker’s private transfer inventory and its actual source zone. The
inventory tool is not published with this skill: any trustworthy record of the
SHA-256 of the table the worker loaded serves.
Keep private tables on that host. This synthetic example runs from the skill directory.

```sh
stratum-schedule-review examples/supervised.txt \
  --supercronic-sha256 8bd55830d565391253e5890d5702fa387907530765b5c025b4249a04b3d39f56 \
  --zone UTC --at 2030-01-01T00:02:00Z
```

Expect three lines to review. Only the daily job has a calendar preview,
at 02:15 UTC. Check the assignment and boot action separately. Verify
source timing, last successful delivery and writer ownership independently.
A preview grants no permission to install or execute the source command.
