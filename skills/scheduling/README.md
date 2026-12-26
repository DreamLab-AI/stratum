# Module: scheduling

| Skill | Use it to | Needs |
|---|---|---|
| `scheduled-jobs` (was `hermes-scheduler`) | Put an approved member application on a calendar or an interval, check and pause it, and review the timing of jobs moved from an earlier scheduler | The signed `stratum` member client on the member's device; for the timing review `stratum-schedule-review` ([commands/schedule-review](../../commands/schedule-review/README.md)) |

The skill is about scheduling in Stratum and applies to any member; its name is the one it has in the migration catalogue (`deploy/skills/catalogue.toml`), kept so that the module fills that slot. The offline timing review is for members moving existing jobs from Agentbox, the system Stratum replaced: it reads the `jobs.json` export of Agentbox's job scheduler or a crontab in the form Supercronic loads, and compares what the old scheduler would have done with what Stratum will do.

**Authority.** The review command has no connection to a node and starts nothing. Scheduling itself is done by the member with the signed client, outside the workspace. A timing report never authorises an activation.

**Private inputs.** Exports and crontabs hold prompts, commands and paths. The report leaves those out, but keep both the input and the report private.

**Not published here.** The skill's last section assumes an inventory of supervised workers that records the digest of each loaded crontab. The tool that makes that inventory is not in this repository; any trustworthy record of the digest serves.

**Not here yet.** Reviewing schedules from other sources such as systemd timers, moving a job's history or cursor, and anything that installs a schedule on the member's behalf.

**Not run in this form.** The command's tests pass here and the skill's three examples were run by hand. No real export, node or member client took part.

**Licence.** The skill and the command are under this repository's licence, AGPL-3.0-only.
