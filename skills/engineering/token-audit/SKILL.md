---
name: token-audit
description: Find where tokens go and investigate usage spikes. Audit Claude Code or Codex token use across selected local JSONL transcripts. Identify busy sessions, cache behaviour, delegation, tool calls and possible automation without sending logs to a service. Review repeated shell actions and ambiguous outcomes.
---

# Explain a usage spike

Use `stratum-usage` only on the member’s selected transcript files or directories. Keep results private. If the paths are unknown, establish the authorised session set first. There is no default scan. Choose a recent UTC window and compare it to an equally long earlier one.

```sh
stratum-usage --days 7 --top 12 "$TRANSCRIPTS"
stratum-usage --days 7 --until 2026-01-01 --json "$TRANSCRIPTS"
```

Pass multiple paths for a combined report. The usual locations are `~/.claude/projects` and `~/.codex/sessions` when available to the member. A copied log may overlap another export. An empty report means no supported usage in the selected window. Check invalid records, counter decreases, the date range and available transcript history before drawing conclusions.

## Interpret the evidence

1. Lead with total tokens, cache reads and output. Compare harness, source and model shares. The report includes reasoning in output. Never add those counters again. Use `--json` for every row, including a cache read fraction in basis points. Billing and remote MCP provider usage require separate evidence.
2. Compare calls per session and sessions per day. First observed input is a proxy for startup context. A partial export can start mid-session. A high cache-read share can be normal. If short sessions repeat large contexts, check tool definitions and session churn.
3. Check hourly activity in UTC. Correlate `exec`, explicit subagent volume, delegation calls, repeated web tools and MCP server counts. Distinguish observations from guesses. A model name, busy hour or CLI session alone cannot identify automation.
4. Use the leading session and project pseudonyms to narrow the audit. To identify one privately, run the same window on a single selected file and match the pseudonym. If requested, `--processes` compares known same-user process names against those exact project directories in this Linux workspace. It cannot see host scheduling or prove which process incurred the usage. Never stop a process from this report.
5. Recommend the smallest change the evidence supports, such as reducing repeated context, limiting a scheduled loop or narrowing a tool grant. Repeat the same comparison afterwards. Do not upload logs or report prompts and tool arguments.

## Check the installation

From this skill directory run `stratum-usage --until 2026-01-01 --days 1 examples`. The two synthetic logs should report 210 tokens, 150 cache reads, 18 output tokens and three sessions. Two overlapping usage records are ignored. No private transcripts are needed.

## Review repeated shell actions

With stratum-usage 0.2 or later, select one member’s project logs and run
`stratum-usage --patterns --days 30 "$TRANSCRIPTS"`. For a synthetic check,
run `stratum-usage --patterns --until 2026-01-01 outcomes` here. Expect
two samples of Cargo check, one clean and one ambiguous, below the sample floor.

Report coverage first. Combined Codex text outputs lack separate stderr and
cannot support this assessment. Look for excluded calls and malformed rows.
The report ranks simple command shapes by a lower bound on clean exits. A
review flag needs 20 samples in three sessions. Progress on stderr is
ambiguous even when a build passed. Look for repeated failures before
suggesting a change. Keep reports private and test improvements independently.
