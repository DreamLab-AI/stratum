# tuning

`stratum-tune` compares edits to a skill on cases the author of the edits never sees. The skill `skill-tuning` in the module [engineering](../../skills/engineering/README.md) drives it.

Use this optional Linux command when a skill has a measurable outcome. A member runs a reviewed target and shares only training feedback with the author. Validation selects an edit before any test output is available. The command neither changes the installed skill nor sends data to a service.

Build with `cargo build --locked --release` and include `target/release/stratum-tune` in the workspace PATH. Run `cargo test --locked` with Python 3 for the integration fixtures. The [skill](../../skills/engineering/skill-tuning/SKILL.md) walks through an offline rehearsal using Bash, jq and stratum-skills. Its [public cases](../../skills/engineering/skill-tuning/examples/spec.json) exercise real MCP search with a synthetic catalogue. The patch gains five terms and preserves two. The rewrite loses two. The terms are related and visible to the example author, so this checks the mechanics only.

## Define a trial

Use the example JSON as a template. Set a new series, a complete seed, 3, 5, 7 or 9 replicates, a per-call timeout of 1–600 seconds and a maximum call count. Supply 1–24 items per split. Use unique IDs and distinct JSON inputs across splits. Each expected object names 1–64 fields. IDs use lowercase ASCII letters, digits, underscores or hyphens, up to 48 characters.

Budget for replicates × (training items + total variants × (validation items + test items)). The seed counts as a variant. Training runs only the seed. The example uses 87 calls. `freeze` checks the maximum for one edit (two variants) and `stage` checks it again for the edits supplied, so set it for two edits if you may stage two. Arms rotate execution order within each item.

Provide a self-contained executable or script. Each invocation reads one JSON object on stdin and writes one JSON object on stdout. For example, a search target might receive

```json
{"skill":"Map trees.","input":"trees","replicate":0}
```

and return

```json
{"answer":{"found":true},"trace":"First result example"}
```

The target runs from a copy in temporary executable storage, with a fresh working directory, temporary HOME and inherited PATH. That storage is the directory `TMPDIR` names, `/tmp` by default, and it must permit execution: on a `noexec` mount the command stops before the phase starts and says so. On a timeout or output overrun the command kills the target's process group. A process that leaves the group (`setsid`), or one the target leaves behind when it exits normally, is not stopped, and interrupting `stratum-tune` leaves the running target and its temporary copy in place. Rely on the worker's limits for those. Spec, edits and target must be regular files, not symbolic links. The program digest covers only the supplied bytes. Pin interpreters, dependencies, models and settings separately. Run trusted code in an isolated worker with appropriate resource and network limits. The target runs with your permissions and could read other local files. Do not give authors access to the evaluator workspace. Review any traces before sharing.

## Inspect the evidence

- `freeze` records the private specification and target hash. Keep the directory private. Review the plan before approving the printed SHA-256.
- `train` writes `packet.json` with the seed, training inputs, attempts and aggregate and per-item scores. It excludes reference fields and both later panels. An infrastructure fault stops packet creation.
- `stage` takes the packet digest and one or two [edits](../../skills/engineering/skill-tuning/examples/edits.json). An anchor must match once. Omit it to replace the whole skill. Use distinct proposal IDs other than `seed`. Record the hypothesis and actual author allocation.
- `validate` prints scores to stderr and the digest of `run.json` to stdout. An edit must improve hard or soft accuracy without reducing either or losing any item's pass count. Any fault on either side disqualifies that comparison. The first eligible edit stays selected unless the second also beats it under those rules.
- `test` rechecks the selection and writes `receipt.json`. Preserve its digest independently. `report` verifies the chain back to the plan and recomputes the comparison without executing the target. Digests detect changes relative to a trusted copy. They do not authenticate the evaluator.

Hard accuracy counts attempts matching all expected fields. Soft accuracy averages the fraction of expected fields matched per attempt. Missing fields fail and extra keys inside `answer` are ignored. Any other top-level key, or anything after the one object, makes the output invalid. Invalid output, more than 16 KiB, a blank trace, a timeout or a failed process count as faults with zero credit. Phase logs retain individual outcomes. The logs are a convenience copy with the error text for each fault; no digest covers them and `report` does not read them. The linked record is `packet.json`, `validation.json` and `receipt.json`. Each phase runs once in a directory: `File exists` means it has already run there. A single fault marks the whole item faulty. Otherwise a strict majority gives one vote per task regardless of replicate count.

## Optional outside review

`run.json` and the report carry objects shaped for a separate review application, which is not published here; nothing in this command contacts it, and every step above works without it. `plans` in `run.json` holds one plan for each comparison, and each comparison in the report has a `dream_result` object, which keeps that application's name. Where a deployment has such an application, inspect each plan before submitting it, because hypotheses and task IDs will be visible to the reviewer, and after testing submit each comparison's `dream_result` object separately. Each arm receipt hashes the compact, key-sorted JSON `evidence` object linking the run receipt, arm and ordered pairs. Keep the full receipt and logs local.

The paired sign test is exact and one-sided, on per-item majority marks with ties dropped, and needs p < 0.05. Any lost task vetoes improvement and faults block a clean decision, so `improved` needs at least five items won and none lost or faulted; a test split of fewer than five items cannot show it. Only the validation choice can receive `review: true`, and only if its verdict is `improved` and it also passes the accuracy rules on test. Treat other results as exploratory. Choose independent tasks and reserve fresh cases for any subsequent revision.

## Check

```sh
cargo test --locked --manifest-path commands/tuning/Cargo.toml
```

runs four trials against a small Python target written by the test, so it needs `python3`. The skill's offline rehearsal is a fuller check: it needs `bash`, `jq` and a `stratum-skills` that accepts the profile of the workspace it runs in.

## Licence

`AGPL-3.0-only`, as the repository. The sign test and tally come from the crate [`pairwise-gate`](https://crates.io/crates/pairwise-gate) (MIT OR Apache-2.0), pinned at 0.1.0. See [NOTICE](NOTICE). `publish = false`: the command is built from this tree at a full commit id.
