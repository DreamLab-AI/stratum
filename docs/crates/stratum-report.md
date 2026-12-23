# stratum-report

The reference application, `stratum-report`, and the test application, `stratum-probe`, both built on `stratum-node-sdk`. Unpublished (`publish = false`): each binary is built from this repository into a job image (`report`, `probe`), loaded into the tenant daemon by hand and approved with its manifest in `crates/stratum-report/manifests/`.

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks.

Diagrams: [NODE-08, the job library and the report](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/node-08-sdk-report.md) · [Step 3b-2 end to end](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/diagrams/stratum/flows-07-step3b2-system.md)

## What it is for

`stratum-report` is the one application the contract names. Once per period it reads the listing of the member's `reports-input/` container through the proxy and writes a small JSON summary to `reports/<installation>-<period>.json`, never overwriting, then reports the outcome on the result route.

`stratum-probe` is never offered to members. Each of its commands checks one rule from inside a real job: what the container can see, its limits, each refusal the proxy promises, and what its workspace slot is and allows. The tests and the host trial run it with its own manifest.

## Commands

| Command | Flags | What it does |
|---|---|---|
| `stratum-report` | `--lease-dir <dir>` (default `/run/stratum`); `--workspace-dir <dir>`, accepted and not used | Reads the environment; GETs `<pod>reports-input/`; waits while `reports-input/stratum-report.pause` exists; computes a body of installation, period, period start and end (or `null` for a manual installation), the listing's SHA-256 and length; PUTs `<pod>reports/<installation>-<period>.json` with `If-None-Match: *`. On 412 it reads the existing resource: same installation and period is `existing`, anything else `conflict`, and a resource gone by then is written again, at most two writes in all (one that vanishes again ends the run as a protocol failure). Waits while `reports-input/stratum-report.pause-result` exists, then reports. Prints one JSON line to standard output. |
| `stratum-probe <command>` | global `--lease-dir`; global `--workspace-dir <dir>` (default `/workspace`); global `--egress-dir <dir>` (default `/run/stratum-egress`, the directory holding the lease's `egress.sock`) | Commands: `mountinfo`, `net`, `cgroup`, `limits-memory`, `limits-pids`, `limits-cpu`, `limits-tmp`, `head-loop`, `flood`, `refusal <case>`, `refusals`, `write`, `exit-with <code>`, `secret --name <name>` and `pause [--millis <n>]` (see below), `egress --host <h> [--port <p>]` (default port 443: opens one tunnel through the lease's egress socket and records the status and, for a refusal, its reason; a 200 is closed at once), and the workspace probes below. With no command it runs the plan in `reports-input/probe-plan.json`, a JSON array of argument lists, writing each step's outcome to `probe/<installation>-<period>-<n>.json`. |

The refusal cases and what each expects: `outside-grant`, `acl` and `other-pod` 403 `outside_grant`; `read-only` and `method` 405; `query` and `body-on-get` 400; `oversize` (65,537 bytes) 413; `bad-secret` 401 `unauthorized`; `not-a-route` 404. A refusal probe sends one request, never retried, and records the expected and the observed answer side by side.

## The workspace probes

Both binaries take `--workspace-dir <dir>`, because the fake container engine appends it, after `--lease-dir`, to any job with a slot mounted at `/workspace`. The report ignores it. The probe's `workspace-*` commands act on that directory; none of them uses the lease socket. In a plan, a step acts on the job's directory unless the step names its own `--workspace-dir`.

| Command | Flags | What it does and reports |
|---|---|---|
| `workspace-stat` | | Changes nothing. `exists`; `root` (owner, group, mode); `entries` at the root; `filesystem` from `statvfs` (`total_bytes`, `free_bytes`, `available_bytes`, `fsid` written as the runner writes it, `read_only`, `noexec`, `nosuid`, `nodev`); `mount`, the line of `/proc/self/mountinfo` that holds the directory (type, source, options, the same four flags); and the user and group the probe runs as. |
| `workspace-write` | `--name <relative>` (default `stratum-probe.txt`), `--body <text>` | Writes the file, making the directories above it, replacing any content, and syncs it. `written`, `bytes`, `error`. |
| `workspace-read` | `--name <relative>` | `bytes` and `sha256` of the whole file; `body`, its first 4,096 bytes as text; `truncated`. |
| `workspace-list` | | `names` at the root, sorted, the first 1,000 in that order; `entries` counts them all; `truncated`. |
| `workspace-fill` | `--limit <bytes>`, `--keep` | Writes `stratum-probe-fill` at the root 1 MiB at a time until a write is refused or the limit is reached, then syncs. `written` is the exact count the kernel accepted; `stopped` is `refused` or `limit`; `error` is the refusal. Prints a progress line every 64 MiB. Removes the file unless `--keep`. |
| `workspace-plant` | | Makes `planted/` at the root holding `link` (to `/etc/hostname`), `locked-dir` (files `a` and `b`, then mode `000`), `locked-file` (mode `000`) and `deep` (50 directories named `d`, with `bottom` in the last). `made` lists each with its error; `entries` is how many entries exist as a result, 58 when all succeed. Makes nothing if `planted/` exists. |
| `workspace-exec` | | Copies its own executable to `stratum-probe-exec` at the root, makes it mode `755`, runs it with `--version` and an empty environment, and removes the copy. `ran`, `exit_code`, `stdout`; or `stage` (`copy`, `chmod`, `run`) and `error`. |

A name must be relative with every part an ordinary name: no `..`, no leading `.` or `/`. Anything else is refused before the filesystem is touched, with `error.kind` `InvalidInput`.

Every failed call is reported as `{"message", "kind", "os_error", "errno"}`: Rust's error kind, the OS error number, and its name where the probe knows it. What the host trial looks for:

| Where | Probe | `error.errno` |
|---|---|---|
| A slot mounted read-only | `workspace-write` | `EROFS` |
| A full slot | `workspace-fill` | `ENOSPC` |
| A slot mounted `noexec` | `workspace-exec`, `stage` `run` | `EACCES` |

## Exit codes

`stratum-report`: 0 for `created`, `existing` or `conflict`; 3 for a reported `insufficient_storage` or `not_granted`; 2 when the node refused it; 1 for any other failure, including an environment it cannot read; 64 for bad arguments. `stratum-probe`: 0, or the code `exit-with` names; 1 when its client cannot be built, its plan cannot be read, or a plan step does not parse or names no probe; 64 for bad arguments. A workspace probe that was refused still exits 0: the refusal is its outcome. Both binaries exit 0 for `--help` and `--version`.

## The manifests

| | `report.json` | `probe.json` |
|---|---|---|
| Containers | `reports-input/` Read (GET, HEAD); `reports/` Read, Write (GET, HEAD, PUT) | `reports-input/` Read (GET, HEAD); `probe/` Read, Write (GET, HEAD, PUT, no DELETE) |
| Workspace | none | none |
| Body limit | 65,536 bytes | 65,536 bytes |
| Limits | 0.5 CPU, 128 MiB, 32 pids, 16 MiB tmp, 600 s | 1 CPU, 256 MiB, 64 pids, 32 MiB tmp, 600 s |
| Image ID | all zeros, a placeholder | all zeros, a placeholder |

## Invariants it holds

- **The report never overwrites.** Its only write is a `PUT` with `If-None-Match: *`.
- **The report reads only what it needs:** the `reports-input/` listing, its two pause flags, and on 412 its own result resource.
- **A missing grant or a full pod is a result, not a crash.** The SDK's `NotGranted` and `InsufficientStorage` become reported `not_granted` and `insufficient_storage` results with no resource.
- **Probe outcomes are kept in the pod**, because a real tenant daemon keeps no job output.

## What it deliberately does not do

- The report decides `existing` on installation and period alone, whatever the rest of the resource says.
- The probe does not judge its own results; it reports expected and observed.
- The workspace probes do not confine themselves: they follow links inside the directory they are given, and `--workspace-dir` may name any directory. The job's container is what confines them.

## Known limits

- Both manifests carry an all-zero image ID; the real image's ID has to be put in before approval.
- `probe.json` asks for no workspace. A run of the workspace probes in a real job needs a copy of it with `"workspace": "read"` or `"write"`.
- `workspace-plant` cannot be run twice in one slot, and what it plants can be removed only by a wipe or by restoring the modes first.
- `workspace-fill` holds 1 MiB and writes through the page cache; the count is of bytes the kernel accepted, synced before it is reported when no write was refused.
- The second pause flag, between the write and the result, is not in the contract; it exists for the test that restarts the proxy before a result is reported.
- The contract gives the report no exit codes beyond "exits 0"; 2 and 3 are the build's choice.

## Step 4f additions: secrets (slice 2)

`stratum-probe pause --millis <n>` waits (at most 60,000), so that a test can act on the node while a plan job runs. `stratum-probe secret --name <name>` asks the lease socket for one secret, once and with no retry, and reports the status and, for a 200, the value's length and SHA-256, never the value. In plan mode (`["secret","--name","api_token"]`) it is how the end-to-end tests see what a lease was given.
