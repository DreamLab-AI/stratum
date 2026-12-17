# Scheduled jobs: running an application on a calendar

A member can install an application to run at stated times: every day at 06:30, every five minutes, on the first of the month. The node makes one job for each time, runs at most the latest one it missed (see [If the node's clock is stepped](#if-the-nodes-clock-is-stepped)), never runs two jobs of one installation at once, and shares its job slots between members.

**Status of schedules: released in `0.1.0-alpha.13`; run on a host in part** ([record](../evidence/step-4/step-4f-slice-1-host-run.md)). This is the first slice of [Step 4f](../design/roadmap.md). An upgrade in place, an hour of two members' five-minute schedules, downtime and a suspension have been run on a real node; three members sharing two job slots (SJ38) passed at `0.1.0-alpha.17` on another node ([record](../evidence/step-4/step-4f-slice-1-host-run.md#alpha17-sj38)); a clock set back (the clock half of SJ39) was run once at `0.1.0-alpha.19` ([record](../evidence/step-4/step-4f-slice-1-host-run.md#alpha19-sj39)). The [contract](../expectations/step-4f.md) lists every case. Secrets ([below](#secrets)), approved egress for jobs ([below](#approved-egress)) and time zones came in later slices, released in `0.1.0-alpha.18` and `0.1.0-alpha.19`.

## What a schedule is, and what it is not

- **Five cron fields, read in UTC or in an IANA zone.** `minute hour day-of-month month day-of-week`. Each field is `*`, a number, a list `a,b`, a range `a-b`, or a step `*/n` or `a-b/n`. Day of week is 0 to 6, and Sunday is 0.
- **UTC unless you name a zone.** On install, without `--tz` the fields are UTC (`app schedule set` without `--tz` keeps the zone the installation has), and a job set for 06:30 runs an hour off local time for half the year where summer time applies. With `--tz Europe/London` (the database's own spelling; `europe/london`, offsets such as `UTC+1` and paths are refused) the fields are that zone's wall clock. Where clocks change, a time that does not exist (02:30 on the night clocks go forward) runs once, at the change, and a time that happens twice (01:30 on the night they go back) runs once, at the earlier instant, so `*/30 * * * *` has no run in the repeated hour. The zone database is bundled with the node and the client; a schedule's period is still the UTC minute of the run. The floor is checked, when the schedule is set, against the real instants of every clock change from that moment to 2099, not only the fields; a schedule that is too frequent only on the night clocks go forward is refused with the zone and the night named (so a floor of a day or more refuses a daily schedule in a zone with summer time, which is 23 hours apart once a year). `app schedule set` without `--tz` keeps the zone the installation has; `--tz UTC` resets it. [Contract](../expectations/step-4f-zones.md): released in `0.1.0-alpha.19`, armed on one node and not run through a clock change (SJ211).
- **Narrower than cron, on purpose.** Refused: month and weekday names, `@daily` and the other macros, a sixth field, `L`, `W`, `#`, `?`, and 7 for Sunday. Also refused: a schedule that restricts both day-of-month and day-of-week. Cron runs such a line when *either* matches, which surprises people; here one of the two must be `*`. A schedule with no possible date, such as 30 February, is refused too. The client tells you which rule a line broke, before anything is sent.
- **At most the latest missed run.** If the node was down, or you were suspended, across several scheduled times, one run is made up: the latest. The others are counted in one audit record and never run. With `--missed skip`, even that one is dropped if it is more than 300 seconds old.
- **Never two runs at once.** While a job of an installation is waiting or running, the next scheduled time does not start another, and makes no job to wait behind it. When the job ends, the rule above applies to whatever was missed meanwhile. The next job also waits until the node has seen the previous job's container stopped. This holds for an installation on an interval (`--schedule <secs>`) as for one on a calendar: a run that takes longer than its interval runs back to back and misses periods; it does not build a queue.
- **A floor.** Two runs of one schedule must be at least 300 seconds apart, counted at their closest: `59,0 * * * *` is 60 seconds apart across the hour, and is refused. The node's administrator and the application's author can each ask for more.
- **One kind for life.** An installation is manual, on an interval (`--schedule <secs>`), or on a calendar (`--calendar`). It cannot be moved from one to another; install the application again.

## For a member

### Run once at a future UTC minute

Use a client and controller built from source with one-off support. The published alpha.28 binaries predate this syntax. Older builds cannot parse a stored one-off calendar. Keep a compatible restore build and a backup from before the first such installation.

```sh
stratum app install 0123456789abcdef0123456789abcdef --calendar "once 2030-01-01T02:00Z" \
    --tz UTC --missed skip --origin https://stratum.example --connect 127.0.0.1:7461
```

Choose a future minute and finish consent before it arrives. The node refuses elapsed times on install or schedule change. A pending grant that activates after the minute has passed gets no backfill. The only accepted one-off form is `once YYYY-MM-DDTHH:MMZ` with the UTC zone. On a change from a local calendar, explicitly set `--tz UTC`.

The one-off uses the ordinary calendar cursor and missed-run policy. With `skip` an occurrence more than 300 seconds late is recorded as missed. Choose `run-latest` only when a late job is still appropriate. After the occurrence there is no further scheduled time. The worker receives the minute ending at the scheduled instant as its period bounds.

A one-off controls automatic dispatch. The installation and its grants remain active, and manual runs in other periods are possible. Inspect the result and withdraw the installation when finished. An external action still needs its own duplicate protection and reconciliation if interrupted.

### Installing on a calendar

```sh
stratum app install 0123456789abcdef0123456789abcdef --calendar "30 6 * * 1-5" \
    --origin https://stratum.example --connect 127.0.0.1:7461
```

Before it asks, the client prints the schedule, up to three upcoming runs in UTC, the missed-run rule, and the three things a crontab line does not say by itself: times are UTC, at most the latest missed run is made up, and there are never two runs at once. Then it shows the ACL changes as every install does.

`--missed run-latest` (the default) makes up the latest missed run after downtime however late; resuming an installation with `app resume` (after a pause or after a restore) starts afresh from the next scheduled occurrence and does not backfill occurrences missed while disabled; after a restore the times passed are recorded in one `schedule.missed` record with the reason `key_disabled`. This is not the case for a member who was suspended and is resumed, whose schedule does get one run for the latest time that passed under `run-latest` (see "Suspended, then resumed" below). `--missed skip` makes no run more than 300 seconds late: use it for anything that must not act on stale time, such as a job that switches something. An application's author can require `skip`; installing it without `--missed` then takes `skip`, and `--missed run-latest` is refused.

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
stratum app schedule <installation> set --calendar "0 */6 * * *" [--tz Europe/London] [--missed run-latest|skip]
stratum app schedule <installation> pause
stratum app schedule <installation> resume
```

`show` prints the schedule, the missed-run rule, whether it is paused, its revision and up to three upcoming runs in UTC. `stratum app show` and `stratum app list` show the schedule too, and `stratum app jobs` shows the time each job was scheduled for.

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

### Very short jobs

Keep the job running until the runner has verified its limits and the controller has opened the signing window. If the container exits before the runner reads its limits, even a successful exit can count as `limits_not_applied`. The controller discards the result and retries. After three failed attempts the job fails. A job that always exits too soon needs to stay running longer. Make operations safe to repeat because an attempt can have side effects before the result is lost. See the [host check](../evidence/step-5/harness-and-fast-exit.md#how-long-the-cgroup-stays-readable-129).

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

Each calendar installation also keeps a durable floor (schema 11, issue #46), raised when the member consents, when the schedule is set, paused or resumed, when a suspended member is resumed and when the owner resumes after a restore. A reset never goes below the floor, so a time from before consent, before the last schedule change or during a pause or suspension does not come back after a back-step. The floor protects only those events. A time passed over by `skip`, an overlap, downtime or a disabled key since the floor was last raised is still an ordinary time again if the clock is set back by more than 300 seconds past it: it can get its one job, late. **A floor set while the clock was ahead holds the schedule.** If the owner changes the schedule, a member consents or a member is resumed while the clock is stepped forward, and the clock is then corrected, the floor lies ahead of the clock. The node cannot tell that from a clock stepped back after the change, so it keeps the floor: the schedule is **held**, with no job made, until real time is within 300 seconds of the cursor, unless the owner changes the schedule first (below). The hold is not silent. The node writes one `schedule.cursor_held` record when it first sees a hold (`until`, `floor`, `cursor`, `now`) and one warning in the controller's log naming the installation and when the hold ends, and writes no second record in that hold episode. `until` is when the hold really ends: 300 seconds before the schedule's cursor. A reset to the floor that is followed by a hold, or a hold that ended and a later one, is a new episode with its own record. The installation's schedule view does not show a hold in this release; the audit record and the log warning are the signal. The hold is as long as the step: a clock that was six hours ahead holds a schedule changed in that time for up to six hours. **Any schedule change by the owner ends a hold** on the node's next tick: set, pause then resume, or resume. The change sets the cursor to the current time, and the schedule runs from there. A change made while the floor is more than 300 seconds ahead of the clock also replaces that floor with the time of the change, and the audit record `installation.schedule_changed` carries the old one as `replaced_floor`, so a far-future floor does not stay behind. Occurrences between the change and the old floor then run as ordinary occurrences. Without an owner change the hold lasts until the clock reaches the cursor less 300 seconds; the other exit is restoring a pre-step backup. **A member's resume and the owner's resume after a restore end a hold but do not replace a far floor**: they keep the later of the old floor and the time of the resume, so a floor set while the clock was ahead stays, and a later back-step of the clock holds the schedule again (one new record) instead of resetting it. That is bounded by the size of the step and is recorded, and an owner's schedule change replaces the floor as above. **After a restart during a hold the warning is not repeated**, because the hold's end is stored; the audit record is the only signal then. No scheduled time ever gets two jobs.

### What the audit log holds

| Record | When |
|---|---|
| `installation.schedule_changed` | A member set, paused or resumed a schedule: the old and new text, the policy, paused or not |
| `schedule.missed` | Scheduled times passed without a job: the first, the last, the count (to 1,000, then `more`) and the reason: `downtime`, `overlap`, `suspended` or `key_disabled`. One record however many passed. For an interval installation it also names `first_period` and `last_period`, and a suspension reads as `downtime` |
| `schedule.cursor_reset` | A calendar schedule had reached a time more than 300 seconds ahead of the clock, which was stepped: `from` and `to`; `to` is the clock, or the floor when that is later (even when the floor is itself more than 300 seconds ahead, in which case a hold follows) |
| `schedule.cursor_held` | The schedule is held because its floor lies more than 300 seconds ahead of the clock: `until` (when the hold ends), `floor`, `cursor` and `now`. One record per hold episode |
| `job.created` | Now carries `scheduled_for` for a scheduled calendar job |
| `job.skipped` with `outcome: late` | A `skip` job waited more than 300 seconds for a slot |

A request that is refused writes nothing.

The worst case one member can impose at the defaults is 16 installations every 300 seconds: 4,608 runs a day, each writing four or five audit records. That is arithmetic. Whether the audit log bears it on a real node has not been measured.

### Upgrading

See [the deployment notes](../../deploy/README.md). The store moves to schema 7, one way: take a backup first.

**Rolling back from time zones.** Time zones add no schema change of their own (the zone has been stored in `installation.schedule_tz` since schema 7), but `0.1.0-alpha.19` moves the store to schema 10, which `0.1.0-alpha.18` refuses to open. A rollback is a restore of the backup taken before the upgrade, and a zone set after the upgrade is lost with it. A build that did open a file holding a zone would read every stored calendar schedule in UTC and **not read `schedule_tz`**: an installation set in `Europe/London` then runs an hour off in summer, with no error. Before any rollback, set zoned schedules to UTC times (`app schedule set --tz UTC`) or pause them.


## Secrets

**Status: released in `0.1.0-alpha.18`; SJ70 and SJ71 passed on one rootless host, and SJ72 passed as a scratch-project restore of a real backup (the live node was not restored in place and no job ran after the restore; [record](../evidence/step-4f/alpha18-host-run.md)).** This is the second slice of [Step 4f](../design/roadmap.md); the contract is [step-4f.md](../expectations/step-4f.md#step-4f-slice-2-secrets-held-by-the-signer-released-per-lease) (SJ45 to SJ79). A job often needs a credential for a service outside the node: an API token, a password. A member sets one for an installation; the node's signer holds it; a running job is given it once.

### The one thing to read first

**The node's operator can read every secret.** They hold root on the host: they read the signer's volume (its identity and the records), the memory of the job that is given a secret, and every backup of the volume. Stratum does not stop that. What it does is narrower: the gate, the tunnel that carries your request, and the node's controller hold only ciphertext, in transit and at rest, and it is encrypted only for the node DID you named (see `--node` below). **A compromised controller cannot read a stored value, but it can plant or replace one, and can cause a value to be released to a job container it chooses**, because it chooses which key a job is given and sets the owner when it makes a key; so a job's secret is yours only while the controller is honest (the fix, an attestation of that binding by something other than the controller, is open work). And an application that is given a secret can send it anywhere it can reach, or write it into your pod or its result; Stratum cannot recall it. If you doubt an application, rotate the credential at the service it belongs to.

### For an application's author

Declare the secrets the application uses in the manifest, at most eight:

```json
"secrets": [
  {"name": "api_token", "required": true, "description": "the report API"},
  {"name": "proxy_password"}
]
```

A name is a lower-case letter then up to 31 lower-case letters, digits or underscores, and unique. `required` defaults to false. A required secret that is not set fails the job at once, before it has a lease or a container, with the outcome `secret_missing`. A job asks its lease socket:

```
GET /_lease/v1/secrets/api_token      Authorization: Bearer <the lease secret>
```

The answer is the value, with `Content-Type: application/octet-stream`. It is given **once per lease and name**: a second ask is 409 `secret_released`, so a job keeps what it was given. 404 means the name is not declared or has no value; 503 `lease_starting` means the lease has not started (retry). **503 `secret_unavailable` is different and is not retried:** the node recorded the release for this lease but its signer did not give the value (it was restarting, or did not answer), and a second ask on the same lease is refused 409 `secret_released` because the node cannot tell a value that arrived from one that did not. End the attempt (a job that cannot do without the secret should exit non-zero); the next lease is given the value. `LeaseClient::secret` does not retry it. It is never an environment variable (the container's configuration is readable on the tenant daemon) and never in the image. In Rust, `LeaseClient::secret(name)` of `stratum-node-sdk` does it and clears the buffer when dropped.

### For a member

```sh
stratum app secret list 0123456789abcdef0123456789abcdef --origin https://stratum.example --connect 127.0.0.1:7461
printf '%s' "$TOKEN" | stratum app secret set 0123456789abcdef0123456789abcdef api_token --node did:nostr:<the node's DID> --origin https://stratum.example --connect 127.0.0.1:7461
stratum app secret set 0123456789abcdef0123456789abcdef api_token --node did:nostr:<the node's DID> --file token.txt --yes --origin https://stratum.example --connect 127.0.0.1:7461
stratum app secret delete 0123456789abcdef0123456789abcdef api_token --origin https://stratum.example --connect 127.0.0.1:7461
```

`list` shows each declared secret as `set`, `unset` or `missing`, with the manifest's words, and **exits 66** while a required one has no value. A value is 1 to 4,096 bytes, read from `--file` or standard input **exactly as it is**, so a trailing newline from `echo` is part of it (use `printf '%s'`). It is never an argument. `set` **requires `--node <DID>`** (or `STRATUM_NODE`): the node DID the administrator gave you, the same one `join --node` takes. A DID read from the node you are talking to is not a trust root, because whoever answers your requests (the tunnel provider, a compromised gate or controller) could name its own DID and sign its own recipient. `set` refuses unless the node answering reports that DID, and it encrypts your value on your machine with `age` to a post-quantum recipient that only the node's signer holds, after checking that the node key's signature over that recipient is by that DID and was made within 300 seconds of your clock; anything else is exit 65, and nothing is sent. Nothing is saved on your machine between runs. It prints the statement above and asks unless `--yes`.

- **Rotation** is another `set`. It applies from the next job; a job already running keeps what it was given. A request signed before the one stored is refused (409 `secret_stale`): set it again.
- **`delete`** removes it. A job that requires it then fails `secret_missing` until it is set again.
- **After a restore** every secret is `missing` (below). Set each again.
- **Exit codes**: 65 for a refusal (`secret_undeclared`, `secret_invalid`, `secret_stale`, a recipient that does not verify or is stale, a node that is not the one named, a name the application does not declare), 66 for `list` with a required secret missing, 64 for a name outside the grammar or a value outside 1 to 4,096 bytes (nothing is sent).

### For the administrator

- **Deploy**: the signer needs the new `secrets` volume. `deploy/compose.yml` has it; see [the deployment notes](../../deploy/README.md) before upgrading.
- **Backups carry no secret values.** After a restore onto a node whose signer holds none, the controller marks each secret it had as set `missing` and writes `secret.lost`; members set them again. This is deliberate: a credential in a stolen backup is live at a third party, and the node cannot revoke it. An in-place restore where the `secrets` volume survives and the keys keep their public keys leaves the secrets live; that has not been run.
- **What the audit log holds**:

| Record | When |
|---|---|
| `secret.set` | The owner set or replaced a secret: its name and the identifier of the request. Also `reason: reconciled` when the controller found one the signer holds that its store did not know (a crash between the two) |
| `secret.deleted` | The owner deleted one |
| `secret.released` | A running job asked for a secret and the controller allowed the signer to be asked: **once per lease and name** (a repeat is refused at the controller and writes nothing). **Written before the signer is asked**, so the log can say a secret was released that the signer then refused, and never the other way |
| `secret.lost` | The signer no longer holds a secret the store recorded as set |
| `job.failed` with `reason: secret_missing` | A job's manifest requires a secret that was not set; it had no lease and no container |

No record carries a value, a ciphertext or any part of one.

### What is and is not defended

| Adversary | Defended | Not defended |
|---|---|---|
| The gate and the tunnel provider | They see the encrypted value only, and a client given `--node` encrypts only for the node that signs with that DID: an answer under another DID is refused | A client that is not told the node DID (`list`, `delete`) trusts the notice, but sends no secret |
| The controller process | It never holds a value. The signer verifies the member's signature itself and builds the recipient event itself | **A compromised controller can plant or replace a value** by re-keying an installation or by giving a job a key of its own making (it sets the key's owner and chooses each lease's key). It can delete a member's secret (a denial of service), open a window for a lease of its own making, and have an installation's secrets released to a container of any image already on the tenant daemon: the runner checks that an image is present, not whose it is |
| The pod proxy | It asks the controller first, which audits | The signer takes no attestation from the controller: anything that holds the signer's app socket can release the value for any lease with an open window, with no audit record |
| A member | Cannot set or read another member's secret, or one the manifest does not declare; a value over 4,096 bytes or a malformed file is refused | |
| A malicious application | Is given only its own installation's declared secrets, once per lease, only while its lease runs, and every release is audited | It can send what it was given anywhere it can reach, or write it into the member's pod. The remedy is rotating the credential |
| The operator | Nothing | Root reads the signer's identity and records and the memory of a running job |

### Limits

- A value is 1 to 4,096 bytes. The signer's request bound of 16 KiB is wider than that needs: measured, a 4,096-byte value makes an 8,914-byte request, and the signer reads requests up to a value of about 9,700 bytes before it answers 413. The measurement is in the contract.
- Eight secrets per application.
- The signer keeps, in memory, the time of the last request for a deleted secret, so the request just replaced cannot be replayed in its minute. After a signer restart the 60 seconds of the signature are the only limit.
- A release is written to the audit log (`secret.released`) before the signer is asked, once per lease and name; a repeat ask is refused 409 at the controller and writes nothing. So a release the signer then failed to make is not retried on that lease.
- At start the signer removes the records of keys it does not hold; started with the wrong `--keys`, it removes them all (see the deployment notes).
- A restart of the signer closes every window until the controller reopens them. The signer forgets which secrets a lease was given, but the controller does not, so a job is not given a second copy.
- The replay floor after a delete lives in the signer's memory and is lost when a key is removed, so a controller that can destroy and re-create a key can replay the request it replaced within 60 seconds of its signature.
- The released value is cleared in the signer, the proxy and the client; the signer client's raw response buffer (the value in base64) is not cleared.
- A key the signer's keystore lists as damaged keeps its secrets at start; a directory with no key behind it is removed.
- Run once on one rootless host at alpha.18 ([record](../evidence/step-4f/alpha18-host-run.md)): the `secrets` volume's ownership (SJ70) and a real job reading its secret (SJ71) passed; the restore (SJ72) was a scratch-project restore, so an in-place restore of the live node and a job after a restore are **not** run; nor is the largest value through the real tunnel.

## Approved egress

**Status: the external class is released in `0.1.0-alpha.18` and was run in part on one rootless host ([record](../evidence/step-4f/alpha18-host-run.md)); the LAN class, re-consent, the server-name check and the actuation class (slice 4b) are released in `0.1.0-alpha.19`; at alpha.19 one rootless host ran the upgrade, SJ115 to SJ118, SJ172, the network half of SJ173 and the server-name check on plaintext ([record](../evidence/step-4f/alpha19-host-run.md)), and the LAN class was not run at alpha.19; at alpha.20 SJ170 passed (with the owner's reading) and SJ171's host-address half was inconclusive, and SJ174 has not been run ([record](../evidence/step-4f/alpha20-host-run.md)).** Slices 3 and 4b of [Step 4f](../design/roadmap.md); the contracts are [step-4f.md](../expectations/step-4f.md#step-4f-slice-3-approved-egress-for-jobs) (SJ80 to SJ118) and [step-4f.md](../expectations/step-4f.md#step-4f-slice-4b-the-lan-class-re-consent-the-server-name-check-and-the-actuation-class) (SJ127 to SJ162; SJ172 and the network half of SJ173 ran on one host at alpha.19; SJ170, SJ171 and SJ174 are host cases and are not claimed). A job has no network. With egress it has one more socket, and through it can open a tunnel to **named destinations** and to nothing else. **The consent you give is now version 2** (it covers the LAN class and an application's declaration that it acts, and the words you are shown changed): an installation consented under version 1 keeps exactly what it consented to, and a client older than the node cannot consent to version 2 terms (exit 67).

### The one thing to read first

**A job that can reach a destination can send there whatever it can read, the secrets you set for it included.** Egress is a permission you give the application, not a filter on what it sends. Four things must all agree before a job can reach a destination: the application's manifest declares it, the administrator approved the application's list **for that class**, the node has the class switched on, and **you consented to it**. No one of them widens what another allows. What you consent to is what the node enforces for your installation; an approval the administrator gives later does not add to it (and one the administrator withdraws takes it away at once).

**A destination is a name, not a place.** Whoever publishes the name decides where it points at each connection (any public address, including the node operator's own), and a shared host or content network may serve other content under the same name; the service never sees inside TLS. The list limits the names a job can ask for, not what answers to them. And a change to the list (the administrator withdrawing an approval, say) reaches connections already open within a few seconds normally, but **up to 300 seconds** if the node's controller has stopped answering the service. The words you are shown at consent say this, and the terms hash covers them.

**What this does not defend.** The node's controller writes the list the egress service enforces for each job, so **a compromised controller can allow any destination for a lease**. The node's operator reads the traffic's metadata (hosts, bytes) and a running job's memory. Stratum states this at consent and does not prevent it.

### For an application's author

Declare the destinations in the manifest: at most eight exact names and ports, and optionally a ceiling on the bytes of one run:

```json
"egress": {
  "external": [
    {"host": "api.example.org", "port": 443},
    {"host": "files.example.org", "port": 8443}
  ],
  "max_bytes": 10485760
}
```

A host is a lower-case DNS name of at least two labels whose last label starts with a letter. **No wildcard, no IP literal, no port range.** Declaring a destination grants nothing.

**The LAN class** is a second list, for devices on the operator's own network, and it is judged differently: the question is not "is it public" but "is it one of the ranges the operator wrote, and is it nothing that no class may reach".

```json
"egress": {
  "external": [{"host": "api.example.org", "port": 443}],
  "lan": [
    {"host": "192.168.10.7", "port": 8080},
    {"host": "boiler.home.example", "port": 443}
  ]
}
```

A LAN host is a DNS name or an IP literal in its **canonical text** (`192.168.10.7`, `fd12:3456::7`) that lies in private space. Leading zeros, hex or decimal forms, brackets, a zone, upper case, an IPv4-mapped or translated form (NAT64, 6to4) and a public address are refused. A host may not be in both lists. A literal is connected to as written and is never resolved; a name is resolved once, after the allowlist, and **every** address it answers with must be in the operator's ranges (one that is not refuses the whole answer). A LAN device is not required to speak TLS, and nothing checks a LAN name's TLS.

**Saying that your application acts.** If the job switches a device or sends a message, say so, and say that a late run must not act:

```json
"schedule": {"missed": "skip"},
"egress": {"lan": [{"host": "192.168.10.7", "port": 8080}], "actuates": true}
```

An application that says it acts is offered **no destination at all** unless the administrator approved actuation for it and the node has it switched on, and the member's consent covers it. **The declaration is yours; the node cannot detect an application that acts and does not say so.**

The job opens a tunnel on its egress socket, read-only in its container at `/run/stratum-egress/egress.sock`, which speaks HTTP `CONNECT` and nothing else. With the SDK:

```rust
let tunnel = client.egress_connect("api.example.org", 443)?; // a plain byte stream
// speak TLS over it with your own trust roots: the service never terminates TLS
```

The socket takes no lease secret. An external tunnel must open with a TLS `ClientHello` that names the destination: the service reads it far enough to read the server name and forwards it unchanged, and a job that asks for one name and names another, sends bytes that are not a hello, or sends nothing, is cut off with nothing sent on (recorded as `server_name`; there is no status to give after the 200). A LAN tunnel is not checked. A refusal comes back as a status and a reason: 403 `not_listed` (not exactly a listed name and port, or an IP literal for an external class), 403 `address_class` (the name answered with an address that does not belong to the class it was listed in, public for an external destination, in the ranges for a LAN one: **one** such address refuses the whole answer, whatever else it holds), 403 `address_class` also for an address the node host holds (from `STRATUM_EGRESS_HOST_ADDRESSES`), in either class: the job is not told that it was a host address, while the usage row and the audit trail keep the specific reason, `lan_host_address` for a LAN destination and `host_address` for an external one, 403 `host_addresses_unset` (LAN ranges are set but no host address was given, so no LAN tunnel is made), 403 `byte_cap`, 403 `lease_expired`, 403 `stale_view`, 429 `rate` (more than 30 `CONNECT` in a minute) or `lease_tunnels` (more than four open at once), 503 `node_tunnels` (thirty-two on the node), 502 `resolve` or `connect`. **Residual oracle (host addresses).** The answer does not name a host address, but it still separates one. A host address inside an allowed LAN range is refused at once with nothing dialled, whereas any other address in the range is dialled and answers 200 or, up to the connect timeout later, 502 `connect`. So an immediate 403 `address_class` for an address inside an allowed range identifies a host address, and so does 403 `address_class` for a public address. A job that sweeps a range can therefore learn which addresses the host holds. The mitigation is that `config apply` refuses a range that overlaps a host address when the controller has the list; keep the ranges off every host address, as below. With no host address given, an external destination is not checked against the host's own addresses (an empty list refuses nothing external: a documented choice, so list the host's addresses to have the check). A tunnel is closed after 60 seconds with no byte either way, at the lease's deadline, when the byte cap is reached, and when the lease or the destination leaves the node's list. Redirects are the job's: each is a new `CONNECT`, checked like any other.

### For a member

```sh
stratum app install 0123456789abcdef0123456789abcdef --origin https://stratum.example --connect 127.0.0.1:7461
stratum app egress  <installation> --origin https://stratum.example --connect 127.0.0.1:7461
```

If the application has egress the administrator approved and the node offers, `install` prints the destinations, the secret names it may be given, the sentence above and a hash of all of it. **The client recomputes that hash from the destinations it printed and sends its own**; it refuses (exit 67, nothing written) if the node's hash is not the hash of the terms it sent, if the node offers a destination the manifest does not declare, or if the secret names are not the manifest's. The node recomputes the terms again when your consent arrives and answers `terms_changed` (exit 67, the ACLs removed) if they differ, for instance because the administrator changed the approval in between: run `install` again. **Only the hash is sent, never a list of destinations**, and what the node stores as your consent is its own computation.

When the administrator later approves more for an application you already installed (a class, or that it acts), **nothing of it is added to your installation**: it keeps what you consented to. `app egress` then says that the node now offers more, and `stratum app egress-consent <installation>` shows the new terms, checks them against the manifest, recomputes their hash and, if you agree, sends the hash. The terms it shows are the whole offer, which may be narrower than before. With nothing more on offer it says so and changes nothing.

`app egress` shows what you consented to, what a job of the installation may reach now, and the bytes carried today of your day's limit. It exits **68** when you consented to destinations and none is in force now (the node's switch is off, the approval was withdrawn). For an installation still waiting for consent it shows what the node would offer now.

### For the administrator

- **Switch a class on in three places**, all off by default: `egress.external_enabled = true` (or `egress.lan_enabled = true` with `egress.lan_cidrs = ["192.168.10.0/24"]` (keep the ranges off every address the host holds; no rootless firewall form is documented or measured, see Limits), or `egress.actuation_enabled = true` for applications that act) in `stratum.toml`; the egress service running (the overlay below); and the application's approval, `stratum application add <manifest> --approve-egress external`, or later `stratum application egress <application> --external on|off`. The three limits: `limits.egress_bytes_per_lease` (default 256 MiB, both directions and every tunnel of one run together, and the smaller of it and the manifest's `max_bytes`), `limits.egress_bytes_per_tenant_day` (default 1 GiB, a UTC day, counted from the service's reports; a run already going can carry past it by what one poll interval allows), and nothing else. None of the three can be set by a guided-setup plan.
- **Approving is approving the whole list** the manifest declares, for every member who then consents: `--approve-egress external|lan|actuation` at `application add`, or later `application egress <application> --external on|off --lan on|off --actuation on|off` (a class left out is off). `application list` shows the three for an application that declares egress. **Write `egress.lan_cidrs` as narrowly as the devices allow.** A range must be inside private space (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`), have no host bits set and overlap nothing no class may reach; at most 16. Whatever it says, the egress service never connects to loopback, a link-local address, the named cloud metadata addresses (169.254.169.254, fd00:ec2::254, 100.100.100.200 and fd20:ce::254; a named list, not every metadata address anyone runs), multicast, an address on a network the service itself is attached to (its bridge, whose gateway is the host), the network or broadcast address of an IPv4 range, or an IPv4-mapped or translated form of any address: that table is the service's own and does not come from the controller. It does **not** know the node's own addresses on your LAN or on its other Docker bridges: keep the ranges off them.
- **Deploy** the overlays, [the deployment notes](../../deploy/README.md) say how: `deploy/compose.egress.yml` adds the one service with a route out (`egress-jobs`, on `egress-out`), the controller's egress socket directory, and the egress bridge; `deploy/tenant-compose.egress.yml` tells the runner where the bridge is and mounts it into the runner, which makes each lease's directory there. Without the overlay the node offers no egress, whatever `egress.external_enabled` says.
- **What the audit log holds**:

| Record | When |
|---|---|
| `application.egress_changed` | The administrator changed an application's approval (`from_<class>`, `to_<class>` for each class that changed) |
| `installation.egress_consented` | A consent was recorded with egress: the destinations (both classes), whether it acts, the secret names the node computed, and the hash |
| `installation.egress_reconsented` | A member consented again: the hash it replaced and the hash now held, the destinations and whether it acts |
| `egress.used` | Once per lease and destination, when the lease has ended: tunnels and bytes each way. Never a byte of content, and no record per tunnel |
| `egress.refused` | Once per lease, destination and reason, when the lease has ended; refusals past the eighth distinct destination are counted together as `other` |

### What is and is not defended

| Adversary | Defended | Not defended |
|---|---|---|
| A malicious application | Reaches only the exact destinations all four agree on; no DNS query is made for a name that is not listed; for an external destination no loopback, private, link-local (the metadata range included), multicast or other non-public address is ever connected to; for a LAN destination only an address in the operator's ranges, never one in the service's own table (loopback, link-local, the named cloud metadata addresses (169.254.169.254, fd00:ec2::254, 100.100.100.200 and fd20:ce::254; a named list, not every metadata address anyone runs), multicast, any mapped or translated form) or on a network the service is itself attached to, and never a name that answers with one address outside them; the first bytes of an external tunnel must be a TLS hello that names the destination; at most four tunnels, 30 `CONNECT` a minute, 60 s idle, the byte cap and the lease's deadline, all enforced by the egress service and not by the job | Sending what it can read, secrets included, to a listed destination; abusing a listed destination that hosts other parties' content (the service never sees inside TLS, so approving a host on a shared front end approves whatever that front end routes for the client, and a request addressed to another site after the right server name is not caught); talking to **any** device and port inside the operator's ranges, **the node's own addresses on the LAN and on its other Docker bridges included if a range holds them**; timing and volume as a channel |
| The application's author | Cannot be offered egress as an application that acts without the administrator's approval of that, the node's switch and the member's consent | **Can decline to say that it acts**: the declaration is the author's own and the node cannot detect an application that acts and does not make it |
| A malicious member | Cannot widen a destination list (it comes from the manifest and the administrator; they only consent); cannot set or read another member's egress; is held to their day's limit | Using their approved applications to the limits |
| The egress service, compromised | Holds no key, no lease secret and no secret value; cannot reach the store or the signer; **cannot choose what a job mounts**: the runner makes each lease's directory of the egress bridge and checks it through a descriptor, and the bridge root is not writable by the service, so it can place `egress.sock` in a directory that is there and nothing else (a link it puts there is a link inside the job's own mount); the store takes only growth in what it reports, for a lease of an installation that consented, bounds the rows and drops a row whose counter is beyond 2^40 | It is the enforcement point: it can connect anywhere its network reaches, misreport usage (including that of other leases of a member who consented), and **take every job's egress away** (it can refuse everything). The directory permissions that keep it out of the bridge root are a host step, not run (SJ115) |
| The controller, compromised | Cannot read a secret value, cannot reach a lease socket, **cannot make the service reach the table of addresses no class may reach or its own networks** (the table is the service's, the ranges it is given are re-checked, and the service reads its own networks itself) | **It writes the egress view, so it can allow any destination for a lease, in any range it states that passes the service's own rules**, and it can record a consent it computed itself |
| The operator | Nothing | Root reads traffic metadata and a job's memory |

### Limits

- **The LAN class has run on a host only in part.** SJ170 passed at alpha.20: a job reached a self-hosted model on a cabled point-to-point link through the service (whether that link counts as "the operator's LAN" is the owner's reading). SJ171's host-address half is inconclusive: a range holding the node host's own address was accepted and dialled, nothing listened there, and reach and closure are both unshown. SJ171 for a container and for the gateway, and SJ174, did not run, so the refusal of the bridge's gateway on the real host is unproven, and no firewall rule was tested ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)). A real TLS handshake through a tunnel (SJ172) and the network half of SJ173 ran on one rootless host at alpha.19 ([record](../evidence/step-4f/alpha19-host-run.md)); the hostile-view half of SJ173 did not. The LAN class is off by default and stays deny by default behind its switch.
- **No wildcards, no per-destination approval** (the administrator approves the whole list of a class), **no job gateway socket** (a job still has no model gateway: the gateway identifies a caller by the member's socket, so a job given it would act with the member's whole grants and budget; it needs a per-job identity in the gateway first).
- **The node's own address on the LAN is refused (from `0.1.0-alpha.21`).** The service excludes the networks it is attached to by itself and the host's other addresses from the list in `STRATUM_EGRESS_HOST_ADDRESSES`. With the node at `192.0.2.10` and `egress.lan_cidrs = ["192.0.2.0/24"]`, `config apply` refuses the range (422, "entry N holds an address of the node's host") when the controller has the list, and the service refuses a dial to `192.0.2.10` (the job sees `address_class`; the usage row and audit trail keep `lan_host_address`) while connecting to the other addresses in the range; with the list empty it refuses every LAN tunnel as `host_addresses_unset`. Keep the ranges off every address the host holds anyway: the list is read at start, so an address the host gains later is not on it, and the firewall rules below are for rootful Docker with the iptables backend only, with no rootless form documented or measured yet (SJ171, SJ175a).
- **An external tunnel must now open with a TLS `ClientHello` naming the destination**, which changes `0.1.0-alpha.18`: a tunnel that opens with plaintext gets the 200 and is then closed (`server_name`). Only the first message is checked; what follows it (bytes in the same write, a second hello after a retry request) is forwarded and not inspected.
- **The host's own addresses on its other networks.** The service excludes the networks it is attached to, and **no others**. The host's **own addresses on its other Docker bridges** (the gateway of each, which is the host) are addressed to the host itself, so the host delivers them locally and Docker's isolation rules between bridges, which filter forwarded traffic, do not apply to them. A range that covers the host's address on **any** of its networks, the LAN or a Docker bridge, lets a job reach every port the host listens on there, and, unless a rule stops it, the ports other containers publish. **Until a rule is measured on your host, keep `egress.lan_cidrs` off every address the host holds, on the LAN and on every bridge.** Two host firewall rules are written down below for **rootful Docker with the iptables backend only**; Stratum does not write them and has not run them. (1) For the host's own listeners and every address it holds, which are delivered locally: an INPUT rule on the `egress-out` bridge interface, for example `iptables -I INPUT -i <egress-out bridge> -j DROP`, with an exception for any host service the egress service must reach. (2) For ports that **other containers publish** on those addresses: a connection to `host-address:published-port` is rewritten to the container in `nat/PREROUTING` and then takes the **FORWARD** path, which the INPUT rule does not see, so it needs its own rule in the `DOCKER-USER` chain, for example `iptables -I DOCKER-USER -i <egress-out bridge> -m conntrack --ctstate DNAT -j DROP`. `DOCKER-USER` does not exist under Docker's nftables backend, where rule (2) has no such form. Both rules are repeated under `ip6tables`. Whether Docker's own isolation chains already drop that rewritten cross-bridge packet depends on the Docker version, the firewall backend and `userland-proxy`, and it has **not been measured** here, so nothing is claimed for it. **Neither rule is shown to act under rootless Docker, which is the documented deployment of the egress service, and no rootless form is documented or measured yet.** There the `egress-out` bridge exists only inside rootlesskit's network namespace, so `iptables -I INPUT -i <egress-out bridge>` run on the host matches nothing and is accepted silently, and the host's `DOCKER-USER` chain is not the one that daemon manages; the path out of that namespace depends on the network driver (slirp4netns or pasta). One observation, at `0.1.0-alpha.18` on one rootless host and not a guarantee ([record](../evidence/step-4f/alpha18-host-run.md)): from the `egress-out` network the host's own TCP ports on its private network were reachable at network level, while the service's classifier refused those addresses. From `0.1.0-alpha.21` the service also refuses every address in `STRATUM_EGRESS_HOST_ADDRESSES`, the host's own addresses, which it cannot read from inside its own network namespace and is therefore given: in the LAN class a resolved address on the list is refused (recorded as `lan_host_address`), in the external class likewise (recorded as `host_address`), the job seeing `address_class` for both, and with ranges set and the list empty every LAN tunnel is refused as `host_addresses_unset`. That list is read at start, so it does not cover an address the host gains later, such as the gateway of a bridge made afterwards, and the firewall rules above stay the answer for those; the refusals have not been run on a host (SJ175a). Host cases SJ171 and SJ173 test both paths (a host listener and a published container port, each on the host's LAN address and on another bridge's gateway) and each run **says which Docker mode it covers**: rootful with the iptables backend, or rootless with slirp4netns or pasta. A run in one mode says nothing about the other.
- **The server-name check does not see inside TLS.** A request addressed to a different site on a shared front end after the right server name is not caught, and a hello with Encrypted Client Hello shows only its outer name. The first message of an external tunnel must be a `ClientHello` naming the destination, and what follows it is not inspected: a tunnel that opens with anything else is cut, and plaintext sent after a correct hello is forwarded.
- **Hostile DNS for a LAN name.** Whoever publishes a LAN name decides which device in the ranges, on the listed port, it points to, at each connection. A tunnel that fails the hello check still holds a slot and an upstream connection for up to ten seconds (bounded by four tunnels a lease, 32 a node and 30 `CONNECT` a minute).
- **The external class has run on one rootless host at alpha.18 and alpha.19; the LAN class has run on one host in part (SJ170 at alpha.20).** The service refuses every address that is not public, so a tunnel to a listener on the same machine cannot be made; the automated tests of a tunnel use an injected resolver and connector, and the end-to-end tests prove the consent, the view, the mount, the wait and the refusals, not a byte to a real destination. On one rootless-Docker host at alpha.18 ([record](../evidence/step-4f/alpha18-host-run.md)): SJ116 and SJ117 passed; SJ118 passed with a local throwaway resolver (DNS rebinding only, no firewall rule tested); SJ115 passed in part: it failed as the host step was first written (the jobs' user had no ACL entry) and passed once the entry was added on a strict default ACL, a job fetching a public page through its tunnel. At alpha.19 on the same host ([record](../evidence/step-4f/alpha19-host-run.md)) SJ115 passed in full except for one limit: the egress service's own credentials, applied from the host and not by a command inside its container, could not create a file in the bridge root, and the same credentials could write in a lease directory. A rootful host did not run.
- **A change reaches the service within a second, and a job's open tunnels close at its next poll**: the controller does not wait for the service to confirm. If the service cannot reach the controller, then once its last answer is 300 seconds old it **closes every open tunnel** and refuses every `CONNECT`.
- **The byte cap is checked per chunk** as it is copied, so a run cannot carry more than its cap; **the day's limit is counted from reports once a second**, so a run already going can carry past it by what one poll interval allows, and several runs of one member at once can each take what remains. A service that restarts is told what the controller already counted for each lease, so a run's own cap holds across the restart; **the day's total undercounts across it**, because the store keeps the larger figure and the restarted service starts again from zero.
- **A launch waits for the egress service**: with the overlay but no running service, a job with approved egress is given no container and its lease expires; a job without egress is not delayed.
- **The destination, not the content, is the control**: the service never sees a path or a header: for an external tunnel it reads the opening `ClientHello` to take the server name, and nothing after it.
- **Existing runners refuse the new create.** A runner older than this slice answers a create that carries egress with 400 (it does not know the member): upgrade the runner before the controller.

## Test a local calendar extension

The optional `external_calendar_contract` test runs a trusted worker against a temporary controller, gate, pod server, runner and lease proxy. The container engine is simulated. **The worker runs directly as your local user.** Review its source before running the test. Use a directory with an executable `worker` and a `manifest.json` for a job with no workspace. The test supplies the image ID.

This probe supports jobs that read JSON from `<first container>/<installation>.json` and update JSON at `<second container>/<installation>.json`. Provide a separate JSON fixture with the following fields.

| Field | Meaning |
|---|---|
| `hour`, `minute` | UTC time |
| `weekday` | Optional UTC weekday from 0 (Sunday) through 6 (Saturday). Omit for daily jobs. |
| `input` | Initial JSON document uploaded after consent |
| `next_input` | Optional replacement JSON uploaded by the member after verifying and replaying the first job. The string `$result_sha256` expands to the SHA-256 of the first result bytes. |
| `first`, `next` | Nonempty maps from JSON pointers in the result to expected values |

The fixture strings `$first` and `$next` in either input or expected values expand to the scheduled Unix minutes. The string `$installation` expands to the installation ID assigned to the test member. The test advances the controller clock to the first occurrence and then three days ahead for daily jobs or three weeks ahead for weekly jobs. For each occurrence it stops the test runner, waits for a pending job and restores wall time before restarting the runner. This keeps lease deadlines within the real signer’s one-day limit. It checks that another member cannot read the output, verifies the two results against the node's recorded hashes and lengths, resubmits each period with a signed request, and checks that the latest missed occurrence alone ran. The companion `external_calendar_contract_once` test uses the initial input only and verifies one scheduled result and its replay. The probe does not exercise Docker resource limits.

```sh
export STRATUM_TEST_POD_SERVER=/path/to/solid-pod-rs-server
export STRATUM_TEST_JOB_DIR=/path/to/verified-build
export STRATUM_TEST_JOB_PROBE=/path/to/calendar.json
cargo test --locked -p stratum-e2e --test e2e external_calendar_contract -- --ignored
```
