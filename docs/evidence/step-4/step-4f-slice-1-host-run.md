# Step 4f slice 1: calendar schedules on a host (9 December 2026)

Two nodes were upgraded in place from `0.1.0-alpha.12` to `0.1.0-alpha.13`, and one of them was run through the contract's host cases ([step 4f](../../expectations/step-4f.md#on-the-host), guide in [scheduled jobs](../../scheduled-jobs.md)). Three of the five cases pass and one passes in part. Not run at this release: SJ38, and the half of SJ39 that sets a host's clock back (SJ38 is [recorded below](#alpha17-sj38), and the clock half of SJ39 [later still](#alpha19-sj39)).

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

- At this release SJ38 (three members, two job slots) and the clock half of SJ39 were checked only by the automated tests; both were run later (see the sections below).
- Node B ran no scheduled job.
- The hour had three installations and two-second jobs. It says nothing about a node at its limits.

<a id="alpha17-sj38"></a>
## SJ38 at `0.1.0-alpha.17`

Run on a third node (**node C**, 11 December 2026) at `0.1.0-alpha.17`, with the report application in its test mode (jobs pause until released). Three installations held jobs: one member with two installations and two other members with one each. The per-tenant limit was raised to 2 for the case, so that holding both slots was possible, and both limits were restored afterwards. `runner.max_concurrent_jobs` was 4 and was set to 2 for the case; the run restored both limits.

Order: the first member's first job and the second member's job took both slots; the first member's second job and the third member's job queued behind them; releasing the second member's job freed one slot. The third member's job (no job running) was claimed before the first member's second job (one already running). A sampler of the store over the run took 100 samples, at most 2 running, **no sample with a member holding both slots while another waited**. **SJ38 passes.** The clock half of SJ39 was not run at that point; see the next section.

<a id="alpha19-sj39"></a>
## SJ39, the clock half, at `0.1.0-alpha.19`

Run once on 11 December 2026 on a node at `0.1.0-alpha.19`, in the same maintenance window as [MG35](step-4e-two-host-run.md#mg35-at-alpha19). Times are UTC. **It meets the reworded SJ39. It was run once.**

**What was done.**

1. Two test members each installed the report application at `*/5 * * * *`: call them **A** and **B**. Their jobs are named below by five-minute mark.
2. At 20:50:24 the administrator suspended B. At 21:00:44, across B's 20:55 and 21:00 marks, B was resumed. A was never suspended.
3. The node's clock was then set back 600 seconds (21:01:36 became 20:51:36). Before this its time was recorded (epoch, uptime and the state of time synchronisation), time synchronisation was switched off, and a watchdog timer was armed on that host to put the clock back after 1,000 seconds if the run died. Nothing was signed during the window.
4. The clock was left set back for about nine minutes, until the node's own time had passed 20:55 and 21:00 again.
5. It was restored **without the network**: true time was computed as the recorded epoch plus the uptime elapsed since, and set directly (21:10:45), then time synchronisation was switched back on and the watchdog cancelled. For the node this was a step forward of 600 seconds.

**What was seen.** The store was read at three points: after the suspension, before the step; at the end of the hold, before the restore; and after the restore.

| Stage | Jobs by mark (each `succeeded`) | Counts printed |
|---|---|---|
| After the resume, before the step | A: 20:50, 20:55, 21:00. B: 20:50, 21:00 | 5 jobs, 0 duplicate pairs, 0 `cursor_reset`, 1 `missed` |
| End of the hold, before the restore | The job list was not printed. Only the per-mark counts were: A 1 at 20:55 and 1 at 21:00; B 1 at 20:55 and 1 at 21:00 | not printed |
| After the restore | A: 20:50, 20:55, 21:00, 21:10. B: 20:50, 20:55, 21:00, 21:10 (the 20:55 job made during the hold) | 8 jobs, **0 duplicate pairs**, **2 `cursor_reset`**, **3 `missed`** |

Reading it:

- B's resume at 21:00:44 made one catch-up job, for 21:00. B had no job for 20:55.
- By the code, setting the clock back put both cursors (at 21:00) 504 seconds ahead of the node's time, more than the 300 second slack, so each was reset: two `cursor_reset` records.
- Inferred: when the node's time reached 20:55 again, A already had a job for it and made no second. B had none, so B got its first job for 20:55. This is the behaviour the reworded SJ39 describes.
- No occurrence of either member has two jobs.
- After the restore the node's time jumped from about 21:00:45 to 21:10:45. Both members got one job, for 21:10; 21:05 was passed over.

**Limits, plainly.**

- **Which record is which is inferred, not read.** The test's reader printed every audit record's details as `{}`: it selects only a few fields and the records it printed had none of them. The three `schedule.missed` records are therefore assigned from the code, not from their contents: one is B's resume (`suspended`, 20:55); the other two are A's and B's after the restore (`downtime`, 21:05). The two `cursor_reset` records are assigned the same way. The counts (2 and 3) were printed; the reasons and times were not.
- **The end-of-hold job list was not printed.** That B's 20:55 job existed by then is from the per-mark counts, and its timing within the hold is not recorded beyond that.
- **Run once**, on one node, with two members and two-second jobs.
- **The test script printed `CASE SJ39 FAIL`.** It was written to the earlier wording ("nothing reruns"). It made four checks, and two tripped:
  - *"`schedule.missed` recorded at the resume"* counted lines containing that text in the first reading. The reader's audit lines carried no record name (see the first limit above), so the count was 0. This is a fault of the reader, not a finding about the node: the same reading's last line did say `missed=1`, which is the resume's record. Consistent with the reworded contract.
  - *"exact job sets at every stage"* required B to have no job for the 20:55 mark and one for 21:00 at each of the three readings, and A one for each. B had a 20:55 job from the end of the hold on, so it failed. That is the case the reworded contract allows: B's 20:55 was passed over, and so ran when its time came again. A's counts were as required. Consistent with the reworded contract; inconsistent with the old one.
  - *"`schedule.cursor_reset` recorded"* (at least one, in the last reading) passed with 2.
  - *"no duplicate pair"* (the reader's count of two jobs for one installation and mark) passed with 0.
- **Why the pass is not "by the script".** The script's verdict was FAIL. The pass is a reading of the printed job lists and counts against the reworded SJ39: no duplicate pair; one catch-up job at the resume; the one occurrence that was passed over got its one job when the clock reached it again. A rerun with a reader that prints the audit details would turn the inference into a reading. The script's checks should be rewritten to the new wording before it is used again.

**The contract was reworded, not the code.** The first wording ("one catch-up run, nothing reruns") described what the code does only for occurrences that have a job. The code remembers a decision as a job row, and a cursor that a reset throws away; a passed-over occurrence leaves neither. Remembering it would need a new stored value and a rule for how far back a stepped clock counts as "the same time again", so it was left out. See [SJ39 in the contract](../../expectations/step-4f.md#on-the-host).
