---
id: WK-08
title: The report application and probe
area: work
governing: [docs/guides/pod-applications.md, docs/guides/scheduled-jobs.md]
adrs: [D05]
sources:
  - crates/stratum-report/src/lib.rs
  - crates/stratum-report/src/report.rs
  - crates/stratum-report/src/probe.rs
  - crates/stratum-report/src/main.rs
  - crates/stratum-report/src/bin/stratum-probe.rs
  - crates/stratum-report/manifests/report.json
  - crates/stratum-report/manifests/probe.json
  - crates/stratum-node-sdk/src/client.rs
  - crates/stratum-node-sdk/src/http.rs
  - crates/stratum-controller/src/api/catalogue.rs
  - crates/stratum-e2e/tests/e2e/support/binaries.rs
  - deploy/Dockerfile
verified_commit: 6c5f77fa606da742a674e976cf36ec89feaf80cd
---
## For developers

`stratum-report` is the worked example of a scheduled job. Once per period it reads the listing of one container in the member's pod and writes one small JSON file, named for the installation and the period, into another. It writes with `If-None-Match: *`, so a second run for the same period never overwrites the first, and it reports its outcome to the controller (`crates/stratum-report/src/lib.rs:6`, `crates/stratum-report/src/report.rs:132`). It does its whole job through the job SDK's lease client, so it has no network, no key and no knowledge of the pod's address (`crates/stratum-report/src/main.rs:43`).

`stratum-probe` is its test twin. It is a job that does the things a job must not be able to do, or must be limited in, so the isolation and enforcement checks have something to observe: each subcommand prints one JSON line, and with no subcommand it runs a plan the test left in the pod (`crates/stratum-report/src/bin/stratum-probe.rs:298`). Both ship as job images built from the same workspace.

Not covered: how the controller records a result (WK-02, held), the runner's creation of the job container (WK-03, held), and the lease socket and retry table the report relies on (WK-06).

## For the business

The report application exists to show the whole path works end to end, and to prove a property that matters for money and audit: running a job twice for the same period produces one report, not two. If the controller restarts, the network drops or the job is retried, the file is written once and the second attempt finds it and says so.

The probe is for the node's own testing. It tries the forbidden things on purpose, such as reading another member's folder or opening a network connection, and records what the node answered. It is not offered to members.

## WK-08.1 The job end to end

```mermaid
sequenceDiagram
    autonumber
    participant R as runner
    participant J as stratum-report
    participant P as pod proxy
    participant O as member pod
    participant C as controller
    R->>J: start with the lease environment and lease directory
    J->>P: GET reports-input/
    P->>O: signed GET
    O-->>J: listing, 200
    J->>J: wait while the pause file exists
    J->>J: build the report body from the environment and the listing hash
    J->>P: PUT reports/installation-period.json, If-None-Match star
    P->>O: signed PUT
    O-->>J: 201, or 412 if it exists
    J->>J: wait while the pause-before-result file exists
    J->>P: POST result with outcome, resource, hash and length
    P->>C: forward the result, unsigned
    C-->>J: acknowledgement with job and state
    J->>J: print one JSON line and exit
```

**What it shows.** The container names are fixed: it reads `reports-input/` and writes `reports/` (`crates/stratum-report/src/report.rs:13`, `crates/stratum-report/src/report.rs:15`). The manifest grants exactly that: read and list on the input, read, list and put on the output, no workspace, a body limit of 64 KiB and a 600 second timeout (`crates/stratum-report/manifests/report.json:7`, `crates/stratum-report/manifests/report.json:8`). The run is read, pause check, write with the idempotency path, second pause check, then the result report (`crates/stratum-report/src/report.rs:132`). The two pauses let a test land a withdrawal, or a crash, between the read and the write, or between the write and the report (`crates/stratum-report/src/report.rs:18`, `crates/stratum-report/src/report.rs:22`). Exit code 0 means created, existing or conflict, 3 a reported `insufficient_storage` or `not_granted`, 2 a refusal and 1 anything else (`crates/stratum-report/src/report.rs:93`).

**Why it is this way.** The report keeps nothing in a workspace and takes `--workspace-dir` only so the fake container engine can pass it (`crates/stratum-report/src/main.rs:24`). A job's standard output is not kept on the real tenant daemon, so the result goes to the controller by the SDK's result call and not by the log (`crates/stratum-report/src/probe.rs:3`, `crates/stratum-node-sdk/src/client.rs:350`).

**Invariant:** a paused report cannot outlive its lease. It polls the pause file once a second with `HEAD` and stops waiting when the next poll would pass the lease deadline less the retry cut-off (`crates/stratum-report/src/report.rs:260`, `crates/stratum-report/src/report.rs:272`).

**Drift:** the crate's own account names one pause file, `stratum-report.pause`, between the read and the write. The code has a second, `stratum-report.pause-result`, between the write and the report (`crates/stratum-report/src/lib.rs:13`, `crates/stratum-report/src/report.rs:22`).

## WK-08.2 Idempotent write on 412

```mermaid
stateDiagram-v2
    [*] --> Putting: PUT with If-None-Match star
    Putting --> Created: 200, 201 or 204
    Putting --> Reading: 412, the resource exists
    Putting --> Failed: any other answer
    Reading --> Existing: 200, same installation and period
    Reading --> Conflict: 200, different installation or period
    Reading --> Putting: 404, it vanished, one more try
    Reading --> Failed: other answer, or vanished twice
    Created --> [*]
    Existing --> [*]
    Conflict --> [*]
    Failed --> [*]
```

**What it shows.** A `PUT` that the pod accepts is `created`. A 412 means a resource is already there, so the report reads it. If its installation and period match, the outcome is `existing`, and if not, `conflict`. In neither case does it write again (`crates/stratum-report/src/report.rs:212`, `crates/stratum-report/src/report.rs:213`, `crates/stratum-report/src/report.rs:226`). A resource that vanishes between the 412 and the read is written again, and twice in a row ends the attempt as a protocol error (`crates/stratum-report/src/report.rs:195`, `crates/stratum-report/src/report.rs:232`).

**Why it is this way.** The SDK retries after a 502, a 504 or a broken connection, where the outcome of the first write is unknown, so a retry of the same conditional request must be safe (`crates/stratum-node-sdk/src/client.rs:270`). `If-None-Match: *` makes the second `PUT` fail with 412 whether or not the first reached the pod, and the follow-up read turns that into a normal result (`crates/stratum-node-sdk/src/http.rs:116`). The result sent to the controller is the same for a retry, so an identical resubmission is acknowledged from the stored answer (`crates/stratum-node-sdk/src/client.rs:350`).

**Invariant:** the report never overwrites a resource (`crates/stratum-report/src/lib.rs:12`).

**Debt:** `existing` is decided from the installation and period named inside the old file, and not from the listing hash it holds. A file with the same installation and period but a different listing hash is still `existing` (`crates/stratum-report/src/report.rs:219`, `crates/stratum-report/src/report.rs:226`).

## WK-08.3 Report body

```mermaid
classDiagram
    class ReportBody {
        installation
        period
        period_start
        period_end
        listing_sha256
        listing_length
    }
    class JobResult {
        outcome
        resource
        sha256
        length
    }
    class Outcome {
        created
        existing
        conflict
        not_granted
        insufficient_storage
    }
    ReportBody ..> JobResult : its bytes give resource hash and length
    JobResult --> Outcome
```

**What it shows.** The body names the installation, the period, the period's start and end, and the SHA-256 and length of the listing as read. The bounds are `null` for a manual-only installation, which has no calendar period (`crates/stratum-report/src/report.rs:47`, `crates/stratum-report/src/report.rs:182`). The result reports the outcome, the resource path and the hash and length of the bytes that are in the pod: the body just written for `created`, or the existing bytes for `existing` and `conflict` (`crates/stratum-report/src/report.rs:240`). Members are in declaration order and the JSON is compact, so the same inputs give the same bytes (`crates/stratum-report/src/report.rs:68`).

**Why it is this way.** The two reportable refusals, an empty 403 and a 507, are turned into results with no resource, so the controller records a reason and not a failed process (`crates/stratum-report/src/report.rs:148`, `crates/stratum-report/src/report.rs:157`).

**Open:** the `Outcome` and `JobResult` types are defined in the work wire crate, which this topic does not cite, so the full set of outcomes the controller accepts is not shown here beyond the five this crate names in code (`crates/stratum-report/src/report.rs:96`).

## WK-08.4 The probe's use in tests

```mermaid
flowchart TD
    T["test harness<br/>crates/stratum-e2e/tests/e2e/support/binaries.rs:138"] -->|"builds and finds"| BIN["stratum-report and stratum-probe binaries"]
    T -->|"fake container engine runs the job"| PB["stratum-probe"]
    T -->|"writes a plan to reports-input"| PLAN["probe-plan.json<br/>crates/stratum-report/src/probe.rs:97"]
    PB -->|"no subcommand"| PL["plan mode<br/>crates/stratum-report/src/bin/stratum-probe.rs:298"]
    PLAN --> PL
    PL --> S1["isolation: mountinfo, net, cgroup files"]
    PL --> S2["limits: memory, pids, cpu, tmp, request flood"]
    PL --> S3["ten refusal cases"]
    PL --> S4["secret and egress calls"]
    PL --> S5["workspace probes: stat, write, fill, plant, exec"]
    S1 --> OUT["one JSON line each, and a file in probe/"]
    S2 --> OUT
    S3 --> OUT
    S4 --> OUT
    S5 --> OUT
```

**What it shows.** The probe has one subcommand per kind of check, and with none it reads a plan, a JSON array of argument lists, and runs each step, printing the outcome and writing it into `probe/` (`crates/stratum-report/src/bin/stratum-probe.rs:45`, `crates/stratum-report/src/bin/stratum-probe.rs:298`). The outcome is written because a job container's standard output is not kept on the real tenant daemon (`crates/stratum-report/src/probe.rs:3`). The probe's own manifest grants read on `reports-input/` and read and put on `probe/`, with more CPU, memory and processes than the report (`crates/stratum-report/manifests/probe.json:7`, `crates/stratum-report/manifests/probe.json:8`). It writes with `If-None-Match: *` into a name that starts with the installation and period, so a repeated step does not overwrite (`crates/stratum-report/src/probe.rs:509`).

**The ten refusal cases** are fixed in a table with the answer the contract expects for each, such as 403 `outside_grant` for a path outside the grant, an ACL or another member's pod, 405 for a method the grant does not declare and 413 for an oversize body. A wrong secret is the proxy's 401 `unauthorized` (`crates/stratum-report/src/probe.rs:364`, `crates/stratum-report/src/probe.rs:397`).

**Why it is this way.** The enforcement is in other processes, the proxy and the runner, so a test of it needs a job that is really inside the container and really sends the bad request. A fake that sends it from outside would not be limited by the job's own mounts and cgroup.

**Invariant:** a plan step cannot run a plan, and a malformed step stops the plan with exit 1 (`crates/stratum-report/src/bin/stratum-probe.rs:339`).

**Open:** which acceptance tests run which probe step is in the end-to-end crate's test files, and only the binary lookup is cited here (`crates/stratum-e2e/tests/e2e/support/binaries.rs:143`).

## WK-08.5 Image build for jobs

```mermaid
flowchart LR
    W["workspace stage<br/>cargo build, both binaries<br/>deploy/Dockerfile:147"] --> R["report image<br/>deploy/Dockerfile:296"]
    W --> P["probe image<br/>deploy/Dockerfile:318"]
    R --> RE["ENTRYPOINT stratum-report<br/>user 65532<br/>deploy/Dockerfile:302"]
    P --> PE["ENTRYPOINT stratum-probe<br/>user 65532<br/>deploy/Dockerfile:324"]
    RE --> M["manifest image_id must be the<br/>image id the runner reports<br/>crates/stratum-controller/src/api/catalogue.rs:159"]
    PE --> M
```

**What it shows.** Both job images come from the same build stage, which builds `stratum-report` with both its binaries, then copy one binary each into a minimal base image pinned by digest (`deploy/Dockerfile:147`, `deploy/Dockerfile:296`, `deploy/Dockerfile:318`). The runner sets no command and overrides the user with 65532, and the lease directory is bind-mounted at `/run/stratum`. Neither image declares a volume, because the runner refuses an image that does (`deploy/Dockerfile:293`, `deploy/Dockerfile:295`). Approval is gated on the same fact: the controller asks the runner for the image and refuses if it is absent or declares a volume (`crates/stratum-controller/src/api/catalogue.rs:159`, `crates/stratum-controller/src/api/catalogue.rs:169`).

**Why it is this way.** The manifest names the image by digest and approval checks that the runner holds exactly that image, so what the operator reviewed is what runs. The shipped manifests carry an all-zero `image_id` as a placeholder, to be replaced with the id of the image the tenant daemon reports before approval (`crates/stratum-report/manifests/report.json:4`, `crates/stratum-report/manifests/probe.json:4`).

**Debt:** the version `0.1.0-alpha.28` is written as a literal in each shipped manifest and again in the build instructions' image tag. The files do not read it from one place (`crates/stratum-report/manifests/report.json:3`, `deploy/Dockerfile:23`).
