# Step 4f slice 1: calendar schedules on a host (9 December 2026)

Two nodes were upgraded in place from `0.1.0-alpha.12` to `0.1.0-alpha.13`, and one of them was run through the contract's host cases ([step 4f](../../expectations/step-4f.md#on-the-host), guide in [scheduled jobs](../../scheduled-jobs.md)). Three of the five cases pass and one passes in part. Not run: SJ38, and the half of SJ39 that sets a host's clock back.

## Setup

| | |
|---|---|
| Node A | A public host, upgraded with one interval installation running. All the scheduling cases were run here. Members **A** (already present) and **B** (new for this run). |
| Node B | A second host, upgraded and checked for health only: no application is approved there. |
| Application | The bundled report job (`stratum-report`, no network, about two seconds a run), approved on node A the day of the run. |
| Before the upgrade | The new controller was started against a *copy* of each live store, in a container with no network. Both copies moved to schema 7 with every table's row count unchanged, apart from the migration's own audit record. |
| Upgrade | On each node: node and signer stopped, the state and keys volumes copied aside, then started on the new images. Both relay subscriptions returned. |
| Clients | Every command was run on a third machine with the `0.1.0-alpha.13` client, through node A's public origin. Times are UTC, read from the node's store. |

## Results

| Case | Observed | |
|---|---|---|
| SJ35 | A installed the report job on a 300 second interval under `0.1.0-alpha.12`; it ran periods 1 to 5. The node was upgraded between two periods. Period 6 was made and started on time (02:00:00) under `0.1.0-alpha.13`, as was every later one: 22 periods by the end of the run, each `succeeded`. | pass |
| SJ36 | A and B each installed the report job with `--calendar "*/5 * * * *"`. From 02:00 to 02:55 each had 12 jobs, one per five-minute mark, each `succeeded` on its first attempt. Every job ended two seconds after it started, so no two of an installation overlapped. Delay from `scheduled_for` to `lease.started`: 0 or 1 second for all 24 (15 at 0, 9 at 1). The interval installation of SJ35 ran its 12 periods in the same hour. Audit: 144 records for the 36 jobs, four a job (`job.created`, `lease.claimed`, `lease.started`, `job.succeeded`) and nothing else. | pass |
| SJ37 | The controller was stopped at 02:57:56 and started at 03:11:06, across the 03:00, 03:05 and 03:10 occurrences. Each calendar installation got one job, for 03:10, and one `schedule.missed` record (`reason` `downtime`, `policy` `run_latest`, `count` 2, naming 03:00 and 03:05). The interval installation likewise got one job and one record counting two periods. The three jobs started at 03:11:37, 31 seconds after the controller: the wait after a restart that the contract states. | pass |
| SJ38 | Not run. Node A is at its member limit with two members who are not part of the run, so a third test member could not be admitted. | open |
| SJ39 | The administrator suspended B at 03:12:05 and resumed B at 03:21:17, across B's 03:15 and 03:20 occurrences. A's jobs ran at both marks. On resume B got one job, for 03:20, started two seconds after the resume, and one `schedule.missed` record (`reason` `suspended`, `count` 1, naming 03:15). B's 03:25 job ran on time and nothing ran twice. The clock was not set back. | part |

## Found on the way

- **An interval installation cannot be paused.** `stratum app schedule <installation> pause` answers exit 58 for one: pausing belongs to calendar schedules, and an installation keeps the kind of schedule it was made with. The one from SJ35 was withdrawn after the run; the two calendar schedules were paused.
- **A test that failed once in CI.** A Step 3b-3 slot test looked for a log line before the background pass that writes it had finished. It now waits for the line. The product code is unchanged.

## Not covered

- SJ38 (three members, two job slots) and the clock half of SJ39 are checked only by the automated tests.
- Node B ran no scheduled job.
- The hour had three installations and two-second jobs. It says nothing about a node at its limits.

## SJ38 at `0.1.0-alpha.17` {#alpha17-sj38}

Run on a third node (**node C**, 11 December 2026) at `0.1.0-alpha.17`, with the report application in its test mode (jobs pause until released). Three installations held jobs: one member with two installations and two other members with one each. The per-tenant limit was raised to 2 for the case, so that holding both slots was possible, and both limits were restored afterwards. `runner.max_concurrent_jobs` was 4 and was set to 2 for the case; the run restored both limits.

Order: the first member's first job and the second member's job took both slots; the first member's second job and the third member's job queued behind them; releasing the second member's job freed one slot. The third member's job (no job running) was claimed before the first member's second job (one already running). A sampler of the store over the run took 100 samples, at most 2 running, **no sample with a member holding both slots while another waited**. **SJ38 passes.** The clock half of SJ39 was not run, so the item stays open.
