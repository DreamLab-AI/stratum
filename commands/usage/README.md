# Local coding usage

Build this optional Linux command with `cargo build --release --locked --target x86_64-unknown-linux-musl`. Stage the resulting `stratum-usage` into a workspace image with [`stratum-skills bundle --binary`](https://github.com/DreamLab-AI/stratum/blob/main/docs/crates/stratum-skills.md#optional-workspace-commands). The [token audit skill](https://github.com/DreamLab-AI/stratum/blob/main/skills/engineering/token-audit/SKILL.md) requires only this command. Run `cargo test --locked` from this directory using the bundled synthetic transcripts. The [changelog](CHANGELOG.md) lists what each version changed.

```sh
stratum-usage --until 2026-01-01 --days 1 tests/fixtures
stratum-usage --json --days 7 "$SELECTED_CLAUDE_LOGS" "$SELECTED_CODEX_LOGS"
```

The default window covers today and six preceding UTC dates. Text tables rank by volume and show the ten largest rows. Use `--top` to adjust them. JSON includes all rows. The command scans selected regular JSONL files, including subdirectories. It skips links encountered during traversal, rejects a link as the root and scans each inode once. Use stable, member-owned directories. It reads each record into memory up to 16 MiB. Invalid or oversized lines are counted and skipped. Memory also grows with unique calls and sessions. A report that cannot be written, because standard output is full or has no reader, is an error with status 1.

## Accounting

- Claude assistant usage records count input, cache creation, cache reads and output separately. Repeated message IDs within a session count once, with request ID as fallback. Distinct tool blocks still count. The first observed usage wins.
- Codex token count events require both the cumulative token total and the last call. The last call supplies the counters. Cached input is already included in input. Repeated cumulative totals in a session are ignored, including across midnight. Decreasing totals are flagged. A reset reusing an earlier total can undercount. Missing events cannot be reconstructed from a snapshot.
- Reasoning is part of output. Cache read basis points use total input including reads and writes. No input gives a null share. First observed input counts only sessions whose first observed usage falls within the window. A partial log may miss the start.
- Usage attribution uses the session metadata and turn context available in that file. Missing session IDs fall back to a file identifier. Different files without stable IDs can double count. Calls with no tool ID count per occurrence. The tool table includes observed tool calls even when their token event is missing.

Project and session keys are the first 20 hexadecimal digits of SHA-256 over the reported working directory or harness-qualified identifier. They are linkable pseudonyms. Model and tool names, MCP server labels and usage patterns can still be sensitive. Reports omit transcript text, arguments, raw paths and process command lines. No network client, provider credential or host daemon is required.

`--processes` optionally checks Linux procfs for same-user codex, claude, stratum, ruflo and claude-flow process names with an exact matching working directory. It cannot attribute spend, identify a generic Node process or inspect other workspaces. The command never signals processes. Use separate operator records to investigate recurring jobs.

## Review repeated shell actions

Version 0.2 adds a separate offline report for coding patterns. Choose one member and project at a time. A combined selection pools its evidence. Keep the report private. A pattern ID identifies a command shape across reports and can be correlated across projects.

```sh
stratum-usage --patterns --until 2026-01-01 "$SELECTED_LOGS"
stratum-usage --patterns --days 30 "$SELECTED_LOGS" |
  jq '.patterns[] | select(.gate=="review")'
```

The mode emits JSON and defaults to 90 UTC dates, the maximum. It recomputes from the selected files so expired evidence drops out and a late result can change an earlier assessment. Save the UTC end date and use frozen inputs for comparisons. There is no background hook, persistent cursor, database write, embedding or automatic promotion. Personal recall stays separate.

### Evidence

* Claude Code needs a Bash tool use and tool result with the same session and tool ID. A clean success needs an explicit false error flag and an empty stderr string. Failures need a nonzero `Exit code N` result. Interrupted, background and missing results are excluded.
* Codex needs session metadata and a structured `exec_command_end` with a call ID, command, status and exit code. A successful run needs separate stderr. A rollout containing only `exec_command` calls and combined text outputs yields no graded results. Inspect `excluded_calls` before interpreting a small sample.
* Repeated copies collapse by harness, session and call ID. Conflicting observations exclude the call. Results are dated at completion. Excluded calls can lack timestamps and count across the input. Malformed lines are counted separately. An incomplete export can bias the sample.
* Only selected single commands for Cargo, Git, Go, npm, pnpm, Yarn, Python modules, Docker and Podman qualify. The [parser](src/patterns.rs) rejects compound commands, quoting and unknown verbs. The label contains approved verb and subcommand names and counts of argument and flag tokens. Paths, argument values, session IDs, tool outputs and command fingerprints stay out of the report. Use the distinct command count to spot many different tasks grouped under one label.

### Scoring

The scoring defaults are carried over from an earlier project of ours, now retired. Give each observation weight 0.5 raised to its age in days divided by 14, measured at the end of the last UTC date. Divide the clean weight by total weight. Successful calls with stderr count as ambiguous and stay in the denominator with failures. Many compilers write ordinary progress to stderr, so compare all three counts. A clean command exit alone cannot establish task success.

Compute a Wilson lower bound with z = 1.96 using the weighted fraction and total weight multiplied by the ratio of sessions to samples. The uncorrected bound exposes the effect of repeated runs in one session. Treat these as ranking heuristics. At least 20 observations across at least three sessions qualify a pattern for review, even when the score is low. Use a low score to investigate failures.