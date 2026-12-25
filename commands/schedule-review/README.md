# Schedule review

Use this optional offline command to compare an exported `jobs.json` with a proposed Stratum activation time. The export is that of the job scheduler in Agentbox, the system Stratum replaced; the command is for members moving schedules from it. Each record needs `id`, `enabled`, `state`, `schedule` (a `kind` of `daily` with `hour` and `minute`, `cron` with `expr`, `interval` with `minutes`, or `once` with `run_at`) and `repeat` (`completed`; `times` may be null or absent); `next_run_at`, `last_run_at` and `last_status` are read when present, and other fields are ignored. The [workflow](../../skills/scheduling/hermes-scheduler/SKILL.md), in the module [`scheduling`](../../skills/scheduling/README.md), covers installation, missed work and withdrawal. Only the signed member client can request a schedule change. This tool has no node connection or job execution path.

Build from this repository at a pinned revision with `cargo build --locked --release --target x86_64-unknown-linux-musl`, and stage `stratum-schedule-review` into the workspace image. `cargo test --locked` embeds the skill's [example](../../skills/scheduling/hermes-scheduler/examples/jobs.json), so it runs in this tree.

```sh
stratum-schedule-review ../../skills/scheduling/hermes-scheduler/examples/jobs.json \
    --zone UTC --at 2030-01-01T00:02:00Z
```

The report includes the snapshot digest, record IDs (as given, up to 128 bytes; a snapshot is refused when an id holds a control character, a line or paragraph separator, a bidirectional control, a zero-width space, joiner or non-joiner, a word joiner, a byte-order mark, a soft hyphen, a Mongolian vowel separator, an invisible operator, a deprecated format character, an interlinear annotation mark or a tag character, which rules out joined emoji; other invisible characters, such as the musical and shorthand format controls, are not caught), counts, last and next times, proposed next times, forecasts and holds. It omits prompt text, commands, directories, credentials and error details. Keep both input and output private. A snapshot that is not in the expected shape is refused with the position of the fault and no quotation of it. An empty file is invalid. A jobs array with zero records only establishes the contents of that particular export.

## Interpreting a match

The released Stratum core library (`stratum-node-core` 0.1.0-alpha.28, from crates.io) supplies the recurring cron, zone and interval calculations. A single timestamp with an explicit offset is converted to one UTC minute in the one-off form `once YYYY-MM-DDTHH:MMZ`, which the client and controller accept from `0.1.0-alpha.29`. The pinned alpha.28 library predates that form, so the command writes the text itself and does not validate it against the node's parser. No timestamp is rounded. Intervals start on epoch boundaries, so the example's 30-minute job due at 00:32 needs review. Moving it to 00:30 would change its timing.

A candidate appears only when the source looks active, the next occurrence matches and there are no detected holds. Resolve missing offsets, failed or incomplete history, elapsed dates, disabled tasks, finite repeats and unsupported expressions independently. Check any reported future divergence with the schedule owner. Recheck the actual activation time, application frequency limits and missed policy with the node. The report cannot establish that writers have stopped or an external action has completed.

## Check subsequent runs

Version 0.2 projects 400 elapsed days from the first matched occurrence of each eligible recurring job. It compares Stratum periods with the completion rule of the Agentbox scheduler as it stood when Stratum replaced it; Agentbox's source is private, so the rule is restated in `src/forecast.rs`. The standalone client uses the same five-field croner 4 parser settings and the supplied IANA zone. It never loads an old scheduler. Use the actual source zone and compare local time zone data before transfer.

```sh
stratum-schedule-review ../../skills/scheduling/hermes-scheduler/examples/clock-change.json \
    --zone Europe/London --at 2026-03-28T08:59:00Z --runtime-secs 90
```

For the same 09:00 first run, the old scheduler's daily rule adds 24 elapsed hours and lands at 10:00 London time after the spring change. Stratum preserves 09:00 local time. The equivalent cron job stays aligned through the forecast. The 30-minute interval advances from completion in the old scheduler, so a 90-second runtime moves its next start to 09:31:30. Stratum keeps 09:30.

The forecast counts the first match and reports the last match and next two UTC times on divergence. A missing source occurrence, such as an ambiguous daily wall time, also blocks a timing proposal. One-off rows have status `single`. Rows with earlier holds have no forecast. The snapshot shares a budget of 250,000 paired steps in input order. An exhausted budget holds remaining recurring schedules. Repeat with `--job ID` for an individual forecast against the same snapshot. This retains the whole file digest and checks every ID for duplicates. Check `selected_job` and `snapshot_records` before interpreting a filtered report. Its counts cover only the selected row.

The model assumes punctual starts, successful runs and one fixed elapsed duration for all jobs (0–86,400 seconds, default zero). Repeat with representative durations. It does not simulate downtime, contention, late starts or the missed-run policy. Sparse schedules may have no further occurrence inside the forecast.

The tool reads up to 4096 records from a regular UTF-8 JSON snapshot up to 16 MiB. Take the snapshot under the source operator’s control. Preserve the original record and its output history for reconciliation. The target runs finite approved applications. A prompt-only automation still needs an appropriate application and a review of its grants.

## Preview supervised schedules

Version 0.3 can read a frozen Supercronic table on the trusted host after the operator has made an inventory of the supervised workers, recording each loaded table's SHA-256. The inventory tool the examples below assume is not published in this repository; any record that gives the digest of the table the worker loaded will do. Use the table the worker actually loaded. Keep the original file, digest, inventory and output private. Do not copy host schedules into a member workspace.

```sh
# digest: the SHA-256 your own record gives for the table this worker loaded.
# Do not compute it from the frozen copy you are about to check.
# (The unpublished inventory tool stored it at
#  .entries["schedule/<program>"].observed.sha256 in its workers.json.)
stratum-schedule-review "$frozen_table" --supercronic-sha256 "$digest" \
  --zone "$source_zone" --at "$proposed_activation"
```

Each entry carries its line number and the SHA-256 of that line's raw bytes without the newline (a trailing carriage return is included); compare them with your record where it holds per-line digests. The whole-file digest must be lower-case hexadecimal. The tool checks the whole file before parsing, includes every line that is neither blank nor a comment and prints only the timing fields of supported calendars. It never runs a command. Check that the selected program and loaded file match independently. A hash match only proves the bytes agree.

Preview is limited to ordinary numeric five-field schedules with an identifiable command boundary and a minimum gap of five minutes. Extended fields, unusual command prefixes, assignments, continuations and special schedules need manual review. A TZ or CRON_TZ assignment also holds subsequent calendar previews, but not earlier ones: where such a line follows a schedule, check by hand which zone the source daemon applied to the lines above it. Limits are 8 MiB, 50,000 entries and 256 candidate calendars. The `--job` selector and the runtime forecast do not apply to tables.

Check the proposed next UTC time against the source daemon and owner expectations, including clock changes, late starts, overlaps and missed work. A table carries no completion cursor or evidence of delivery. Record the last confirmed occurrence separately. Review the workload and destination grants before choosing a finite application. Never use an old command as a job specification.

## Check

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Twelve tests, all offline.

## Licence

AGPL-3.0-only ([LICENSE](LICENSE)). See [NOTICE](NOTICE).
