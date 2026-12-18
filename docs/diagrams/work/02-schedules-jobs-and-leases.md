---
id: WK-02
title: Schedules, jobs and leases
area: work
governing:
  - docs/guides/scheduled-jobs.md
  - docs/expectations/step-4f.md
  - docs/expectations/step-3b.md
  - docs/design/ADR.md
adrs: [D05, D06]
sources:
  - crates/stratum-node-core/src/schedule.rs
  - crates/stratum-node-core/src/calendar.rs
  - crates/stratum-controller/src/work/scheduler.rs
  - crates/stratum-controller/src/work/launch.rs
  - crates/stratum-controller/src/work/reconcile.rs
  - crates/stratum-controller/src/work/enforce.rs
  - crates/stratum-controller/src/work/owners.rs
  - crates/stratum-store/src/schedule.rs
  - crates/stratum-store/src/job.rs
  - crates/stratum-store/src/lease.rs
  - crates/stratum-store/src/lifecycle.rs
  - crates/stratum-work-wire/src/runner.rs
  - deploy/tenant-compose.gate.yml
  - docs/design/ADR.md
  - docs/guides/scheduled-jobs.md
  - crates/stratum-store/src/schema.rs
  - crates/stratum-runner/src/cli.rs
  - deploy/README.md
  - docs/crates/stratum-runner.md
  - crates/stratum-controller/tests/step3b2/work.rs
  - docs/crates/stratum-controller.md
verified_commit: 04a35c5071231eadd8b29e8afe3378643726474c
---
## For developers

An installed application that runs on a calendar becomes three kinds of record, each with its own small state machine. A **period** is only arithmetic: an interval schedule anchors on the activation time rounded down to a multiple of the interval (`crates/stratum-node-core/src/schedule.rs:74`), and a calendar schedule names a period by whole minutes since the epoch (`crates/stratum-node-core/src/calendar.rs:584`). A **job** is the store's row for one period of one installation, with up to three attempts (`crates/stratum-store/src/lease.rs:705`). A **lease** is one attempt: a claim that lets the controller start one container, hold its signing window and accept one result.

The controller runs the loop. The scheduler wakes every second or on a cause (`crates/stratum-controller/src/work/scheduler.rs:105`) and does four things in order: supervise sidecar epochs, make period jobs, make calendar jobs, claim eligible jobs (`crates/stratum-controller/src/work/scheduler.rs:114`, `crates/stratum-controller/src/work/scheduler.rs:117`, `crates/stratum-controller/src/work/scheduler.rs:120`, `crates/stratum-controller/src/work/scheduler.rs:123`). Each claimed lease is launched by its own task under the owner's lock (`crates/stratum-controller/src/work/scheduler.rs:575`, `crates/stratum-controller/src/work/launch.rs:184`). A second worker, the reconcile, runs every 2 seconds while any lease is current and does a full pass at least every 30 seconds. It judges leases against the runner's list of containers, at the intervals set at `crates/stratum-controller/src/work/reconcile.rs:59` and `crates/stratum-controller/src/work/reconcile.rs:62`. A controller restart resumes from the last recorded step: the first successful pass reopens every started lease's window and a claimed lease is judged from the runner's list (`crates/stratum-controller/src/work/reconcile.rs:198`, `crates/stratum-controller/src/work/reconcile.rs:469`).

The store decides every transition inside one transaction, and the controller never decides alone. Both the planner and the claim re-check one job at a time per installation (`crates/stratum-store/src/schedule.rs:642`, `crates/stratum-store/src/lease.rs:848`).

The start gate (issue 129, merged into `bed2fc6f`) changed the tail of a launch. When the runner holds the container, the controller records the lease `started` first and sends the release second, and the reconcile re-sends the release for a started lease whose container the runner still lists as held (`crates/stratum-controller/src/work/launch.rs:351`, `crates/stratum-controller/src/work/launch.rs:366`, `crates/stratum-controller/src/work/reconcile.rs:450`). The gate is **off by default**: the runner turns it on only when given both `--start-gate` and `--start-gate-dir`, which default to empty, and both empty means no gate (`crates/stratum-runner/src/cli.rs:79`, `crates/stratum-runner/src/cli.rs:86`, `crates/stratum-runner/src/cli.rs:1010`). `deploy/tenant-compose.gate.yml` sets them through their environment forms (`deploy/tenant-compose.gate.yml:30`), and the deployment notes keep it off until the real-engine runs pass (`deploy/README.md:254`, `docs/crates/stratum-runner.md:19`). A runner without the gate omits `held`, which the controller reads as false (`crates/stratum-work-wire/src/runner.rs:843`). The controller has no flag of its own: it branches only on the runner's answer, and a held-false answer takes the plain path (`crates/stratum-controller/src/work/launch.rs:251`, `crates/stratum-controller/src/work/launch.rs:254`). A definite refusal of the release ends the lease without a result first, then closes the window and stops the container (`crates/stratum-controller/src/work/launch.rs:375`, `crates/stratum-controller/src/work/launch.rs:376`, `crates/stratum-controller/src/work/launch.rs:377`). The runner's own half of the gate is WK-03.

Not covered: how the runner creates and verifies a container (WK-03), the workspace slot a job mounts (WK-04), the wire types and lease secret (WK-05), the pod proxy that serves a started lease (WK-06), approved egress and secrets for a job (WK-07), and the result route's idempotency.

## For the business

A member can ask for an application to run at set times, such as every morning at 06:30 or every five minutes. The node makes one job for each time. If the node was down or the member was suspended and several times went by, it runs only the most recent one, and notes in its audit log how many it passed over. If the member prefers that a late run never happens, the `skip` choice drops even that one when it is more than five minutes old.

Two things are guaranteed to the member. An installation never has two jobs running at once, so a slow run does not pile up a queue behind itself. And at the default settings no member can take more than two of the node's four job slots, and the node serves the member with the fewest running jobs first. A job gets up to three counted attempts, with a pause of 30 then 120 seconds between them; an attempt the node refused before starting it does not count.

When a member is suspended, their jobs, running or waiting, are cancelled and lose their authority at the moment the suspension is recorded, and the node then stops the running containers. On resume, the latest missed time runs once, not all of them, unless the member chose `skip` and that time is more than five minutes old.

The start gate is an optional safety step an administrator can switch on for a node. With it, a very short job is held until the node has checked its limits, so it cannot finish before the node is ready to record what it did. Without it, such a job can be counted as a failed attempt and retried.

## WK-02.1 Periods: interval arithmetic and calendar occurrences

```mermaid
flowchart TB
    subgraph IV["Interval installation, schedule_secs 300 to 604800, or 0 for manual"]
        A1["anchor = activation time rounded down to a multiple of the interval<br/>crates/stratum-node-core/src/schedule.rs:74"]
        A2["latest ended period = elapsed since anchor divided by interval, less one<br/>crates/stratum-node-core/src/schedule.rs:109"]
        A3["run the latest ended period, skip the ones between<br/>crates/stratum-node-core/src/schedule.rs:124"]
        A1 --> A2 --> A3
    end
    subgraph CL["Calendar installation, five cron fields and a zone"]
        C1["period = occurrence in whole minutes since the epoch<br/>crates/stratum-node-core/src/calendar.rs:584"]
        C2["occurrences after the cursor up to now, counted to 1001<br/>crates/stratum-store/src/schedule.rs:238"]
        C3["runs = policy is run_latest, or the latest is at most 300 s old<br/>crates/stratum-store/src/schedule.rs:240"]
        C1 --> C2 --> C3
    end
    A3 --> P1["Store.consider_interval, one transaction<br/>crates/stratum-store/src/schedule.rs:999"]
    C3 --> P2["Store.consider_calendar, one transaction<br/>crates/stratum-store/src/schedule.rs:872"]
    P1 --> W{"job of the installation<br/>pending or running?"}
    P2 --> W
    W -->|"yes, nothing written"| WAIT["Waiting: periods considered when that job ends<br/>crates/stratum-store/src/schedule.rs:725<br/>crates/stratum-store/src/schedule.rs:642"]
    W -->|"no"| MAKE["insert the pending job for the latest<br/>crates/stratum-store/src/schedule.rs:1023<br/>crates/stratum-store/src/schedule.rs:932"]
    MAKE --> MISS["one schedule.missed record for the rest, reason overlap or downtime<br/>crates/stratum-store/src/schedule.rs:1050<br/>crates/stratum-store/src/schedule.rs:937"]
```

**What it shows.** Both schedule kinds reduce to "the latest period that has ended gets a job, the earlier ones are counted". An interval keeps no cursor and reads the highest period that already has a job (`crates/stratum-store/src/schedule.rs:721`). A calendar installation keeps a cursor and moves it to the latest occurrence in the same transaction as the job (`crates/stratum-store/src/schedule.rs:930`). The count of passed-over times is capped at 1000 and marked `more` beyond it (`crates/stratum-node-core/src/calendar.rs:57`, `crates/stratum-store/src/schedule.rs:260`).

**Why it is this way.** A controller that was down must not cause a burst of runs, so only the latest period runs (`crates/stratum-node-core/src/schedule.rs:122`). `stratum-node-core` does arithmetic only and the controller passes `now` (`crates/stratum-controller/src/work/scheduler.rs:149`). The decision is made from a read first, and a write transaction opens only when a job is to be made, because the scheduler asks every second (`crates/stratum-store/src/schedule.rs:878`, `crates/stratum-store/src/schedule.rs:889`). Under `skip`, a calendar job never leased and scheduled more than 300 seconds ago is recorded `skipped` with outcome `late` instead of being claimed (`crates/stratum-store/src/schedule.rs:529`, `crates/stratum-store/src/schedule.rs:1107`).

**Invariant:** a period that already has a job gets no second one: the schema's `UNIQUE (installation_id, period)` refuses it, and the planners check first so the refusal is not the normal path (`crates/stratum-store/src/schema.rs:391`, `crates/stratum-store/src/schedule.rs:335`, `crates/stratum-store/src/schedule.rs:721`).

## WK-02.2 The job's states

```mermaid
stateDiagram-v2
    [*] --> pending: job.created for a period, crates/stratum-store/src/schedule.rs:1023
    pending --> running: claim_lease, crates/stratum-store/src/lease.rs:926
    pending --> skipped: calendar job under skip, 300 s late, crates/stratum-store/src/schedule.rs:752
    pending --> failed: ceiling, workspace or secret refusal, crates/stratum-store/src/job.rs:1014
    pending --> cancelled: withdrawal, suspension, disable or removal, crates/stratum-store/src/lease.rs:652
    running --> succeeded: result created or existing, crates/stratum-store/src/job.rs:241
    running --> conflict: result conflict, crates/stratum-store/src/job.rs:242
    running --> failed: result that ends the job, workspace refused or attempts exhausted, crates/stratum-store/src/lease.rs:755, crates/stratum-store/src/lease.rs:707
    running --> pending: attempt ended, retry after 30 s then 120 s, crates/stratum-store/src/lease.rs:727
    running --> cancelled: lease revoked, crates/stratum-store/src/lease.rs:652
    succeeded --> [*]
    conflict --> [*]
    failed --> [*]
    skipped --> [*]
    cancelled --> [*]
```

**What it shows.** A job is `pending` until a lease claims it, `running` while it holds a current lease, and ends in one of five final states. The transition `running` to `pending` is the retry: the store returns the job with a `next_eligible_at` of 30 seconds after the first attempt and 120 after the second (`crates/stratum-store/src/job.rs:564`, `crates/stratum-store/src/lease.rs:727`). After the third counted attempt it is `failed` instead (`crates/stratum-store/src/lease.rs:705`). The claim is the only way in to `running` (`crates/stratum-store/src/lease.rs:926`), and a result maps to its state in one place (`crates/stratum-store/src/job.rs:239`, `crates/stratum-store/src/lease.rs:1068`).

**Why it is this way.** D06 puts every transition in a local transaction so a restart can reconcile by stable identifiers (ADR D06, `docs/design/ADR.md:26`). An attempt counts once its container has started, not at claim (`crates/stratum-store/src/lease.rs:980`). A create the runner refuses before it began (`create_expired`, `conflict`, `workspace_mismatch`) costs no attempt, and every other refusal counts (`crates/stratum-controller/src/work/launch.rs:515`). A job whose workspace is refused fails at once, because another attempt would meet the same slot (`crates/stratum-store/src/lease.rs:755`).

**Invariant:** only a `pending` job can be claimed, and one at its attempt ceiling cannot (`crates/stratum-store/src/lease.rs:796`, `crates/stratum-store/src/lease.rs:801`).

## WK-02.3 One scheduler pass

```mermaid
sequenceDiagram
    autonumber
    participant SC as pass<br/>crates/stratum-controller/src/work/scheduler.rs
    participant ST as Store<br/>crates/stratum-store/src/schedule.rs
    participant JB as eligible_jobs<br/>crates/stratum-store/src/job.rs
    participant LS as claim_lease<br/>crates/stratum-store/src/lease.rs
    participant LN as launch run<br/>crates/stratum-controller/src/work/launch.rs
    Note over SC: wakes on a cause or every second<br/>scheduler.rs:79
    SC->>ST: consider_interval for each interval installation (scheduler.rs:200)
    SC->>ST: consider_calendar for each calendar installation (scheduler.rs:149)
    SC->>ST: skip_late_jobs, skip policy over 300 s (scheduler.rs:184)
    SC->>JB: eligible_jobs with the per-member limit (scheduler.rs:316)
    Note over JB: one job per installation, fewest running<br/>jobs of the member first<br/>job.rs:645, job.rs:650
    JB-->>SC: jobs in claim order
    SC->>SC: skip a candidate until its earlier leases have settled (scheduler.rs:568)
    SC->>LS: claim_lease with node and member limits (scheduler.rs:617)
    Note over LS: re-checks node capacity, installation busy,<br/>member capacity in its own transaction<br/>lease.rs:846, lease.rs:849, lease.rs:853
    LS-->>SC: lease claimed, job running (lease.rs:926)
    SC->>SC: publish the listing to the proxy view (scheduler.rs:647)
    SC->>LN: spawn the launch task with the secret (scheduler.rs:575)
```

**What it shows.** The controller owns the clock and the store owns the decisions. The pass makes jobs first, then reads the eligible ones in the store's claim order and claims them one at a time, each claim re-counting the node's, the installation's and the member's current leases inside its own transaction (`crates/stratum-store/src/lease.rs:846`, `crates/stratum-store/src/lease.rs:848`, `crates/stratum-store/src/lease.rs:853`). A candidate that cannot be claimed yet is passed over and does not keep other members' jobs out of the pass (`crates/stratum-controller/src/work/scheduler.rs:340`, `crates/stratum-controller/src/work/scheduler.rs:577`). At the defaults a member holds at most two of four slots (`docs/guides/scheduled-jobs.md:134`).

**Why it is this way.** Fairness and the single running job are in the read: the eligible query excludes any installation with a current lease, takes one job per installation, and ranks each by the member's current leases plus the job's place in the member's own queue (`crates/stratum-store/src/job.rs:636`, `crates/stratum-store/src/job.rs:645`, `crates/stratum-store/src/job.rs:650`). The claim then repeats the checks so two owners cannot race past a limit (`crates/stratum-store/src/lease.rs:846`). A claim is also skipped until each earlier lease of the job, and the latest lease of its installation, is shown stopped with its window closed, because the next job could otherwise start while a container is still being stopped (`crates/stratum-controller/src/work/scheduler.rs:567`, `crates/stratum-store/src/lease.rs:1428`).

**Invariant:** the claim refuses a second current lease for an installation inside its own write transaction, so one installation never holds two current leases even if two passes raced; the settle barrier before the claim is what keeps a stopping container of an expired lease from overlapping the next (`crates/stratum-store/src/lease.rs:848`, `crates/stratum-store/src/lease.rs:849`, `crates/stratum-controller/src/work/scheduler.rs:567`).

## WK-02.4 The lease's states

```mermaid
stateDiagram-v2
    [*] --> claimed: claim_lease, crates/stratum-store/src/lease.rs:910
    claimed --> started: start_lease records the container, crates/stratum-store/src/lease.rs:972
    claimed --> expired: ClaimLost, LimitsNotApplied or WorkspaceRefused, crates/stratum-store/src/lease.rs:1250
    claimed --> expired: Deadline, crates/stratum-store/src/lease.rs:1249
    started --> expired: Deadline or SidecarUnresponsive, crates/stratum-store/src/lease.rs:1247
    started --> ended: result recorded, crates/stratum-store/src/lease.rs:1088
    started --> ended: container exited without a result, crates/stratum-store/src/lease.rs:1155
    claimed --> revoked: suspension, removal, withdrawal or disable, crates/stratum-store/src/lease.rs:621
    started --> revoked: the same causes, crates/stratum-store/src/lease.rs:621
    ended --> [*]
    expired --> [*]
    revoked --> [*]
    note right of started
        A held container is recorded started
        before it is released, crates/stratum-controller/src/work/launch.rs:351.
        The release then has three outcomes,
        crates/stratum-controller/src/work/launch.rs:366.
    end note
```

**What it shows.** `claimed` and `started` are the only current states (`crates/stratum-store/src/lease.rs:90`). A lease is `started` only once the controller has recorded the container name and the start time and has counted the attempt (`crates/stratum-store/src/lease.rs:972`, `crates/stratum-store/src/lease.rs:980`). It leaves `started` by a result (`crates/stratum-store/src/lease.rs:1088`), by an exit without a result (`crates/stratum-store/src/lease.rs:1155`), by its deadline (`crates/stratum-store/src/lease.rs:1249`) or by revocation (`crates/stratum-store/src/lease.rs:621`). Which expiry causes may take which state is in one match (`crates/stratum-store/src/lease.rs:1247`).

**Why it is this way.** Without the start gate, `started` is recorded only for a container already running (`crates/stratum-controller/src/work/launch.rs:280`). With it, a held container is recorded `started` before the release, so a controller that dies after the release has a started lease whose window the reconcile reopens on every pass until one call reopens them all, and not a claimed lease that the reconcile would expire under a running payload (`crates/stratum-controller/src/work/launch.rs:351`, `crates/stratum-controller/src/work/reconcile.rs:198`). A definite refusal of the release ends the lease without a result at once, before the window is closed and the container stopped (`crates/stratum-controller/src/work/launch.rs:375`, `crates/stratum-controller/src/work/launch.rs:376`, `crates/stratum-controller/src/work/launch.rs:377`); the lease is then no longer `started`, so the reconcile's held-release branch, which acts only on a started lease, cannot fire for it (`crates/stratum-controller/src/work/reconcile.rs:430`, `crates/stratum-controller/src/work/reconcile.rs:450`).

**Invariant:** a `started` transition re-reads the lease, the job and the owner's generation in its own transaction, so a stale launch completion does nothing (`crates/stratum-store/src/lease.rs:965`, `crates/stratum-store/src/lease.rs:967`).

**Debt:** a refused release costs the job an attempt: `start_lease` has counted it (`crates/stratum-store/src/lease.rs:980`), the refusal arm says nothing ran (`crates/stratum-controller/src/work/launch.rs:369`), and ending the lease without a result leaves the count as it is (`crates/stratum-controller/src/work/reconcile.rs:538`, `crates/stratum-controller/src/work/reconcile.rs:539`, `crates/stratum-store/src/lease.rs:1170`); the controller test asserts the job's attempts equal 1 after a refusal (`crates/stratum-controller/tests/step3b2/work.rs:1143`). By contrast a create refused before anything began counts no attempt (`crates/stratum-controller/src/work/launch.rs:514`), and the runner's page counts a never-released exited container on purpose (`docs/crates/stratum-runner.md:35`); the refusal path's attempt cost is not stated as a rule in any governing page.

**Debt:** the launch discards the result of ending the lease (`crates/stratum-controller/src/work/launch.rs:375`), and `end_started` returns false on a transient store failure (`crates/stratum-controller/src/work/reconcile.rs:550`, `crates/stratum-controller/src/work/reconcile.rs:552`). If that write and the stop both fail, the lease stays started and the reconcile's held-release branch can still release the container once the refusal's cause has cleared (`crates/stratum-controller/src/work/reconcile.rs:450`); the controller page records the same case (`docs/crates/stratum-controller.md:235`).

## WK-02.5 Launching a lease, with and without the start gate

```mermaid
sequenceDiagram
    autonumber
    participant LN as steps<br/>crates/stratum-controller/src/work/launch.rs
    participant PV as proxy view
    participant RN as runner
    participant SG as signer
    participant ST as Store<br/>crates/stratum-store/src/lease.rs
    LN->>PV: wait until the proxy holds the lease, no lock (launch.rs:169)
    LN->>LN: take the owner lock, re-check launchable (launch.rs:184)
    LN->>RN: create with not_after 30 s ahead (launch.rs:202)
    RN-->>LN: limits_verified, state, held, released
    alt limits_verified is false
        LN->>ST: expire LimitsNotApplied, attempt counted (launch.rs:208)
    else already released and exited
        LN->>ST: record started, no limits failure (launch.rs:211)
    else not running
        LN->>ST: expire ClaimLost, counted, with exit code (launch.rs:224)
    else running
        LN->>LN: re-check launchable (launch.rs:237)
        LN->>SG: open the signing window until the deadline (launch.rs:730)
        LN->>LN: re-check launchable, close the window if stale (launch.rs:246)
        alt held is false: no gate, or released and running
            LN->>ST: record started, nudge the proxy view (launch.rs:280)
        else held is true
            LN->>ST: record started first (launch.rs:351)
            alt start_lease stale or store unreachable
                LN->>SG: close the window (launch.rs:354)
                LN->>RN: stop the held container (launch.rs:355)
            else recorded
            LN->>RN: release, sent once under the lock (launch.rs:366)
            alt released
                RN-->>LN: payload runs
            else definite refusal
                LN->>ST: end the lease without a result first (launch.rs:375)
                LN->>SG: close the window (launch.rs:376)
                LN->>RN: stop the container (launch.rs:377)
                Note over LN: the lease is no longer started, so a failed<br/>stop is retried by the full reconcile pass,<br/>never by a second release (reconcile.rs:484)
            else outcome unknown
                Note over LN: lease stays started, window open,<br/>the reconcile sends the release again<br/>launch.rs:384
            end
            end
        end
    end
```

**What it shows.** A launch is a chain of re-checks around three external effects: the runner's create, the signer's window and the release. Every effect is preceded by `Store.lease_launchable` under the owner lock, which requires the lease `claimed`, the job `running`, the installation `active` in its generation, the owner `active` and the key enabled (`crates/stratum-controller/src/work/launch.rs:185`, `crates/stratum-store/src/lease.rs:1579`, `crates/stratum-store/src/lease.rs:1600`). A refused create is classed by `create_failed`: unknown outcome is recorded and left to the reconcile, a workspace mismatch expires the lease `WorkspaceRefused` and every other refusal expires it counting the attempt unless the runner never began it (`crates/stratum-controller/src/work/launch.rs:451`, `crates/stratum-controller/src/work/launch.rs:467`, `crates/stratum-controller/src/work/launch.rs:470`).

**Why it is this way.** Issue 129: on a rootless daemon a very short job can be gone, with its scope, before the runner reads its cgroup limits, so the attempt was counted `limits_not_applied` and retried (`docs/guides/scheduled-jobs.md:98`, `crates/stratum-controller/src/work/launch.rs:206`). The gate holds the payload until limits are verified and the window is open (`crates/stratum-controller/src/work/launch.rs:251`). If `start_lease` is stale or the store cannot be reached, nothing has run: the window is closed and the held container stopped (`crates/stratum-controller/src/work/launch.rs:352`). Recording `started` before the release means a crash between them leaves a lease the reconcile can act on, where the reverse order would have left a running payload under a `claimed` lease. The release is sent once under the lock because resending an unknown outcome would hold the owner's lock for a client timeout per send while the runner is unhealthy (`crates/stratum-controller/src/work/launch.rs:325`, `crates/stratum-controller/src/work/launch.rs:330`).

**Why a refused release is never sent again.** The launch ends the lease first (`crates/stratum-controller/src/work/launch.rs:375`), so a stop that then fails leaves a container whose lease is not current, and the reconcile reaches it through the arm for a lease that is not current, which stops and removes it and never releases it (`crates/stratum-controller/src/work/reconcile.rs:484`). With no current lease only the full pass lists such a container, and that runs at least every 30 seconds (`crates/stratum-controller/src/work/reconcile.rs:62`, `crates/stratum-controller/src/work/reconcile.rs:246`); the owner-scoped pass lists only owners that still have a current lease (`crates/stratum-controller/src/work/reconcile.rs:223`). The window close is retried by enforcement. The runner's release handler answers `conflict` for four causes: not started, not running and never released, a limits mismatch after which it kills the container, and a marker that could not be written (`crates/stratum-work-wire/src/runner.rs:1224`, `docs/crates/stratum-runner.md:112`); any of them, as any other 4xx, now ends the lease and nothing releases the container afterwards, so the question of a second release after a failed stop does not arise.

**Invariant:** the launch releases a held container only after the signing window is open and `started` is recorded, in that order in code (`crates/stratum-controller/src/work/launch.rs:241`, `crates/stratum-controller/src/work/launch.rs:351`, `crates/stratum-controller/src/work/launch.rs:366`).

## WK-02.6 The reconcile: restart recovery and the held release

```mermaid
flowchart TB
    W["worker loop, every 2 s while a lease is current<br/>crates/stratum-controller/src/work/reconcile.rs:163"]
    W --> SC{"scope"}
    SC -->|"woken or 30 s due: full list of the node"| FL["runner.containers none<br/>crates/stratum-controller/src/work/reconcile.rs:246"]
    SC -->|"otherwise: each owner with a current lease"| OL["runner.containers some owner<br/>crates/stratum-controller/src/work/reconcile.rs:223"]
    W --> EX["expire started leases past deadline first<br/>crates/stratum-controller/src/work/reconcile.rs:188"]
    W --> RW["every pass until one reopens them all: started leases windows<br/>crates/stratum-controller/src/work/reconcile.rs:197"]
    FL --> AO["act_on_owner under the owner lock<br/>crates/stratum-controller/src/work/reconcile.rs:409"]
    OL --> AO
    AO --> SK{"launch of this process<br/>still in flight?"}
    SK -->|"yes"| SKIP["leave it<br/>crates/stratum-controller/src/work/reconcile.rs:422"]
    SK -->|"no"| ST{"lease state"}
    ST -->|"started, container exited"| EN["end without a result, exit code kept<br/>crates/stratum-controller/src/work/reconcile.rs:432"]
    ST -->|"started, held and running"| RL["release again, a failure is retried next pass<br/>crates/stratum-controller/src/work/reconcile.rs:456"]
    ST -->|"started, container absent from the list"| EA["end without a result at once<br/>crates/stratum-controller/src/work/reconcile.rs:496"]
    ST -->|"claimed, not launching"| LC["judge_lost_claim<br/>crates/stratum-controller/src/work/reconcile.rs:468"]
    ST -->|"not current, including a lease ended by a refused release"| SR["stop and remove the container, retried each full pass<br/>crates/stratum-controller/src/work/reconcile.rs:484"]
    LC -->|"container shown started"| CT["expire ClaimLost counted, stop<br/>crates/stratum-controller/src/work/reconcile.rs:94"]
    LC -->|"created, never started"| NC["expire ClaimLost uncounted<br/>crates/stratum-controller/src/work/reconcile.rs:96"]
    LC -->|"absent from the list"| AB["expire uncounted only 30 s after this process started<br/>and after any unknown create's not_after<br/>crates/stratum-controller/src/work/reconcile.rs:102"]
```

**What it shows.** One worker does both the quick exit poll and the full reconcile. A pass lists the runner's containers and acts owner by owner under the owner's lock; each lease is judged by its recorded state against what the list shows (`crates/stratum-controller/src/work/reconcile.rs:261`, `crates/stratum-controller/src/work/reconcile.rs:429`). The start-gate addition is the `started` and held branch: the runner lists a container as held only while it is running, gated and unreleased, and the controller sends the release again (`crates/stratum-controller/src/work/reconcile.rs:450`, `crates/stratum-work-wire/src/runner.rs:912`). That branch cannot fire for a lease whose release was refused, because the launch has already ended it. It runs in both the full and the owner-scoped pass, so a held container is retried about every 2 seconds, not every 30 (`crates/stratum-controller/src/work/reconcile.rs:233`, `crates/stratum-controller/src/work/reconcile.rs:264`).

**Why it is this way.** An unreachable runner, or a failed call, is never evidence that a container stopped, so a list proves a *claimed* lease's container absent only if it began after every create of unknown outcome could have landed and at least 30 seconds after this process started (`crates/stratum-controller/src/work/reconcile.rs:98`, `crates/stratum-controller/src/work/owners.rs:103`). The held release extends the same stance: an unknown release is left open and retried, and only a definite refusal ends the lease and stops the container (`crates/stratum-controller/src/work/launch.rs:375`, `crates/stratum-controller/src/work/launch.rs:384`). What makes a repeat release harmless is that the runner answers a released container without writing, which the controller relies on and the runner (WK-03) provides (`crates/stratum-controller/src/work/reconcile.rs:454`).

**Invariant:** the container loop skips any lease this process is still launching, so a reconcile pass cannot judge a claim whose create is in flight; and a failed runner list ends the pass with nothing concluded (`crates/stratum-controller/src/work/reconcile.rs:422`, `crates/stratum-controller/src/work/reconcile.rs:250`).

## WK-02.7 Suspension stops work and resume catches up once

```mermaid
sequenceDiagram
    autonumber
    participant LC as lifecycle<br/>crates/stratum-store/src/lifecycle.rs
    participant LS as revoke_and_cancel<br/>crates/stratum-store/src/lease.rs
    participant EN as enforcement worker<br/>crates/stratum-controller/src/work/enforce.rs
    participant RN as runner
    participant SK as after_owner_resumed<br/>crates/stratum-store/src/schedule.rs
    LC->>LS: in the suspension transaction, scope owner (lifecycle.rs:515)
    LS->>LS: every current lease revoked (lease.rs:621)
    LS->>LS: every pending or running job cancelled (lease.rs:652)
    Note over EN: woken with a Suspension cause, re-checks it<br/>enforce.rs:452
    EN->>EN: ask the signer to sync, close the owner's windows (enforce.rs:474, enforce.rs:477)
    EN->>RN: stop_owner, then list to prove stopped (enforce.rs:493)
    Note over LC,SK: no job is made or claimed for a suspended member<br/>crates/stratum-store/src/schedule.rs:598, crates/stratum-store/src/job.rs:633
    LC->>SK: resume_member calls it in the resume transaction (lifecycle.rs:609)
    SK->>SK: one schedule.missed with reason suspended (crates/stratum-store/src/schedule.rs:489)
    Note over SK: calendar installations only, an interval<br/>installation records the gap as downtime<br/>crates/stratum-store/src/schedule.rs:455, crates/stratum-store/src/schedule.rs:1053
    SK->>SK: job for the latest only if the policy allows, derived id (crates/stratum-store/src/schedule.rs:493)
```

**What it shows.** Suspension and removal revoke the member's leases and cancel their jobs in the same transaction that records the suspension, so no reader sees a suspended member with a live lease (`crates/stratum-store/src/lifecycle.rs:515`, `crates/stratum-store/src/lease.rs:604`). The enforcement worker then does the effects the store cannot: it closes the owner's signing windows and stops every container of the owner, of every generation, and proves it with a list (`crates/stratum-controller/src/work/enforce.rs:477`, `crates/stratum-controller/src/work/enforce.rs:493`). On resume, a calendar installation gets one `schedule.missed` record and one job for the latest occurrence if the policy lets it run, in the resume transaction, so a scheduler pass that comes late writes no second record (`crates/stratum-store/src/schedule.rs:469`, `crates/stratum-store/src/schedule.rs:489`).

**Why it is this way.** The authority to run is in the store, so revocation must commit before anything else acts. Enforcement is repeatable: a resumed member's queued suspension work finds the member no longer suspended with that number and does nothing (`crates/stratum-controller/src/work/enforce.rs:452`). The job made on resume has an identifier derived from the installation and the period because the store has no caller to draw one (`crates/stratum-store/src/schedule.rs:493`); a second job for the same minute is refused by the schema (`crates/stratum-store/src/schema.rs:391`, `crates/stratum-store/src/schedule.rs:335`).

**Invariant:** no job is claimed for a member who is not `active` in the job's generation, in the eligible read and again in the claim (`crates/stratum-store/src/job.rs:633`, `crates/stratum-store/src/lease.rs:820`).
