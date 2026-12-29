# Sequential workspace handoffs

A single member can move a task between coding sessions, people and local commands. Each step gets the entire accepted output of its predecessor. The original input, intermediate results and recovery history stay together in one private checkpoint. Workflows are data. The handoff protocol executes no workflow text. The separate session command inspects Git and runs only validators supplied explicitly on its command line.

Build on Linux with Rust 1.89 or newer and `cargo build --release --locked`. Put `target/release/stratum-chain` on the workspace PATH. Run `cargo test --locked` with Git, Bash and jq available alongside the [packaged templates](../../skills/engineering/stream-chain/examples). The [skill](../../skills/engineering/stream-chain/SKILL.md) includes a manual walkthrough and an automated Bash and jq example for inspecting a workspace.

## Handoff protocol

| Command | Effect |
|---|---|
| `start PLAN INPUT STATE` | Freeze a named workflow and seed in a new file. Return status. |
| `status STATE` | Show run ID, checkpoint digest, completed count, next ID, current worker and recoveries. |
| `take STATE --checkpoint DIGEST --worker LABEL` | Reserve the next step and emit a JSON packet with its task, input and ticket. |
| `finish STATE --ticket DIGEST OUTPUT` | Accept one complete result and advance. |
| `recover STATE --ticket DIGEST --reason TEXT` | Record why an interrupted claim was released and invalidate its ticket. |
| `read STATE [--step ID]` | Write an accepted output verbatim. Without an ID the entire chain must be complete. A result that cannot be written whole is an error, whether or not its last line ends with a newline. |

Use `-` for input or output read from stdin. Feed only complete, verified results to finish. A producer that fails after writing part of a result can leave valid-looking text. Stage its output and check its exit status first.

Each run has a random ID. A ticket is the SHA-256 digest of the serialised reserved state. Status shows the current digest, so a coordinator that lost its packet can still reconcile the reservation. Concurrent claims are serialised with a local directory lock. An old ticket cannot advance a newer checkpoint. Recovery leaves accepted steps untouched. The coordinator must reconcile any external changes independently. The client cannot undo an external action or guarantee it happens only once.

## Storage and limits

Use a dedicated private directory on a persistent local volume with file locking, atomic rename and directory sync. Keep a single authoritative checkpoint. Forking or restoring an obsolete copy can replay actions. A label identifies a worker for review. It provides no authentication. Anyone who can rewrite the checkpoint can change history. Keep the state, packet, intermediate files and status under the member's control. Share only approved task text and inputs.

The client accepts 1–32 steps, each with a unique ID and a task up to 4 KiB. Use ASCII letters, digits, dots, underscores and hyphens for names, IDs and worker labels up to 64 bytes. Inputs and outputs are nonblank UTF-8 without NUL bytes up to 1 MiB each. The serialised state is capped at 40 MiB including JSON escaping, with up to 128 recoveries per run. Use reviewed references to large artefacts when needed. Verify their content and access separately.

## Single-agent sessions

Version 0.2.0 adds `stratum-chain session` for a coding assistant resuming work in a trusted local checkout. Use the [session skill](../../skills/engineering/lazy-fetch/SKILL.md) for the complete loop and a [sample plan](../../skills/engineering/lazy-fetch/plan.md). The existing handoff commands retain their original state format.

Set STATE to an absolute path under a private directory on persistent storage outside the repository. Run from the Git checkout root with an existing HEAD. The commands below take the form `stratum-chain session "$STATE" COMMAND`. On every mutation after init, put `--at "$AT"` before COMMAND. Use the checkpoint from the last output you reviewed. Every successful change returns a new checkpoint.

| Command | Effect |
|---|---|
| `init PLAN --blueprint add-feature --preview` | Parse headings and pending bullets without creating state. Omit --preview to start. |
| `resume` | Show the next task, reservation, changes, recent commits and last five events. |
| `gather SYMBOL` | Find up to 80 tracked filenames containing a literal string. |
| `history` | Show the full task list, event journal and per-sprint results. |
| `begin` and `finish NOTE` | Claim the next task and record its result. |
| `block REASON` and `recover REASON` | Pause work or reconcile an interruption and invalidate old checks. |
| `add TASK` and `remove ID REASON` | Append work or remove a pending task. Retain preparation and at least one work item. |
| `journal NOTE` and `snapshot FILE` | Record a decision or save the current checkpoint at a fresh path. A snapshot copies checkpoint data only. |
| `check tests -- COMMAND ARGS...` | Run the chosen validation suite with stdin closed and output routed to stderr. |
| `check security -- COMMAND ARGS...` | Run a separate, scope-appropriate review. Inspect its coverage. |
| `advance NOTE` | Document the sprint and advance after all tasks and both checks pass on the same working tree. |

Checks run directly with the calling account’s permissions and environment. Choose trusted programs and review arguments. The caller controls the validation criteria. The journal records the program, argument digest, exit outcome, time and working tree digest. It omits command output. Keep sensitive data out of arguments and notes. Nothing starts automatically on a hook or reconnect.

During a check the reservation is saved before releasing the directory lock. Other sessions can inspect progress. If the caller disappears, establish what is still running and reconcile effects before recovering. Recovery invalidates late results. It neither kills nor restarts an external command. Three failed attempts in one sprint require explicit recovery. Elapsed time spans the first and last recorded events of each sprint, including breaks. First pass means exactly two checks and no failures on a completed sprint.

### Validation boundaries

The client compares HEAD, branch, staged entries, file modes and SHA-256 of tracked and nonignored untracked file contents. It hashes symbolic link targets without following them. Submodule coverage stops at staged gitlinks. An untracked nested repository or linked worktree inside the checkout is refused. Move it out or ignore it. Ignored build outputs, dependencies, external tools and services require independent checks. No filesystem snapshot is taken. Avoid concurrent edits and verify any separate review snapshot covers the intended source. Use Git and a trusted PATH in a dedicated Linux checkout with openat2 support. Repository configuration and the Git environment are trusted. The client disables only the fsmonitor and hooks settings. Configured filters or signature programs can still run during inspection. Nested mount crossings are refused. Git listings are limited to 16 MiB each and total scanned file data to 1 GiB per inspection.

The plan accepts 32 sprints, 512 task IDs including preparation and removed tasks, and 4,096 events per checkpoint. Titles, single-line notes and task text fit 4 KiB each. Review the preview against the requirements. Only level-two headings and single-line bullets are imported. Keep one authoritative checkpoint. Anyone who can change it can rewrite history. Use the member’s approved shared-memory service for long-lived project facts.
