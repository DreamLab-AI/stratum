---
name: autoresearch
description: "Run iterative code optimisation experiments. Change one implementation or build setting, benchmark it and retain improvements that pass correctness checks within a fixed budget."
---

# Iterative benchmark experiments

Use this for code optimisation, not literature searches. Identify the user outcome, metric, unit, direction, representative input, scope, correctness tests, time budget and smallest meaningful improvement. Follow the authorised scope. Check project evidence and, where available, search stratum-memory for previous experiments before repeating work.

## Establish the baseline

Use a dedicated writable Git checkout with a base commit. Keep the benchmark and dataset fixed. Isolate concurrent work and preserve other people's changes. Use a trusted command that emits one JSON object on stdout, for example `{"latency":12.4}`. Send diagnostics to stderr. Include each editable source file using `--file`. The benchmark must leave those files and HEAD unchanged.

```sh
stratum-experiment run --label baseline --metric latency --unit ms --goal lower \
  --file src/search.rs --samples 5 --seconds 90 --limit 20 -- ./bench/search
stratum-experiment status
```

Use `--goal higher` for throughput or accuracy. Defaults are three samples per measurement, 120 seconds per sample and twenty trials after baseline. The default journal is outputs/autoresearch.jsonl in the checkout. Use `stratum-experiment --journal outputs/another.jsonl` before a subcommand for a different contract. Keep journals outside version control unless the project explicitly tracks results.

## Run one hypothesis at a time

1. Record the proposed mechanism and the acceptable trade-offs. Save a reversible patch for the current best revision. Keep a separate record of the exact command, data revision and environment. Never include secrets in labels or arguments.
2. Change only the intended files. Run functional checks and a negative control. Stop and record any failure before benchmarking.
3. Repeat the baseline command with a new label. The tool compares medians and reports the best measurement, raw samples and latest result. Its improvement flag is numerical. Verify significance, memory use, correctness and power or cost constraints independently.
4. Keep an improvement only after those checks pass. Preserve the patch or commit it according to project policy. Reverse only your own rejected changes and verify the diff. The tool never edits code, commits or rolls back changes.
5. Check status before another iteration. The journal closes at the limit or after three successive gains below one percent, including ties and regressions. Use `stratum-experiment stop` between runs. Interrupt a running command first when necessary. An interrupted measurement is not a result.

The journal checks command identity and run parameters. It cannot detect changed data or benchmark internals outside the tracked files. For GPU work use only an assigned device, synchronised timings, consistent warm-up and a fixed power and load regime. Avoid claiming a gain if the distributions overlap materially. Report baseline, best verified result, costs, discarded trials, stop reason, revision and remaining uncertainty. Store only verified reusable findings through the authorised member memory service when available.
