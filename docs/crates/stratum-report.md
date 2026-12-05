# stratum-report

The reference application, `stratum-report`, and the test application, `stratum-probe`, both built on `stratum-node-sdk`. Unpublished (`publish = false`): each binary is built from this repository into a job image (`report`, `probe`), loaded into the tenant daemon by hand and approved with its manifest in `crates/stratum-report/manifests/`.

Step 3b-2 is built on main and not yet proven end to end or on the host.

Diagrams: [NODE-08, the job library and the report](../diagrams/node/08-sdk-report.md) · [Step 3b-2 end to end](../diagrams/flows/07-step3b2-system.md)

## What it is for

`stratum-report` is the one application the contract names. Once per period it reads the listing of the member's `reports-input/` container through the proxy and writes a small JSON summary to `reports/<installation>-<period>.json`, never overwriting, then reports the outcome on the result route.

`stratum-probe` is never offered to members. Each of its commands checks one rule from inside a real job: what the container can see, its limits, and each refusal the proxy promises. The tests and the host trial run it with its own manifest.

## Commands

| Command | Flags | What it does |
|---|---|---|
| `stratum-report` | `--lease-dir <dir>` (default `/run/stratum`) | Reads the environment; GETs `<pod>reports-input/`; waits while `reports-input/stratum-report.pause` exists; computes a body of installation, period, period start and end (or `null` for a manual installation), the listing's SHA-256 and length; PUTs `<pod>reports/<installation>-<period>.json` with `If-None-Match: *`. On 412 it reads the existing resource: same installation and period is `existing`, anything else `conflict`, and a resource gone by then is written again, at most twice. Waits while `reports-input/stratum-report.pause-result` exists, then reports. Prints one JSON line to standard output. |
| `stratum-probe <command>` | global `--lease-dir` | Commands: `mountinfo`, `net`, `cgroup`, `limits-memory`, `limits-pids`, `limits-cpu`, `limits-tmp`, `head-loop`, `flood`, `refusal <case>`, `refusals`, `write`, `exit-with <code>`. With no command it runs the plan in `reports-input/probe-plan.json`, a JSON array of argument lists, writing each step's outcome to `probe/<installation>-<period>-<n>.json`. |

The refusal cases and what each expects: `outside-grant`, `acl` and `other-pod` 403 `outside_grant`; `read-only` and `method` 405; `query` and `body-on-get` 400; `oversize` (65,537 bytes) 413; `bad-secret` 401 `unauthorized`; `not-a-route` 404. A refusal probe sends one request, never retried, and records the expected and the observed answer side by side.

## Exit codes

`stratum-report`: 0 for `created`, `existing` or `conflict`; 3 for a reported `insufficient_storage` or `not_granted`; 2 when the node refused it; 1 for any other failure, including an environment it cannot read; 64 for bad arguments. `stratum-probe`: 0, or the code `exit-with` names; 1 when its client cannot be built or its plan cannot be read; 64 for bad arguments.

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

## Known limits

- Both manifests carry an all-zero image ID; the real image's ID has to be put in before approval.
- The second pause flag, between the write and the result, is not in the contract; it exists for the test that restarts the proxy before a result is reported.
- The contract gives the report no exit codes beyond "exits 0"; 2 and 3 are the build's choice.
