# Module: statistics

| Skill | Use it to | Needs |
|---|---|---|
| `statcraft` | Run SPSS-syntax statistics on a local CSV, TSV, SAV or spreadsheet file and read the results as JSON: descriptives, group comparisons, ANOVA, correlations, regression, crosstabs, reliability | `statcraft-run` ([commands/statcraft](../../commands/statcraft/README.md)) |

One skill and its [syntax reference](statcraft/references/spss-syntax.md). The command runs on the member's files in the workspace, starts no service and makes no network request.

**The engine is someone else's.** `statcraft-run` is a small runner over [StatCraft](https://github.com/kobaltgit/StatCraft) 0.4.3, by the StatCraft Contributors, under MIT or Apache-2.0. This repository carries no copy of the engine: the build fetches one pinned source archive, checks its SHA-256, changes one line of a manifest to use a later spreadsheet reader, and compiles four of its crates with the runner. The syntax reference in this module is the engine's own `syntax-help` output and is under the engine's licence. StatCraft's authors are not affiliated with this project and have not reviewed the runner. SPSS is a trademark of IBM; the syntax is named for compatibility only.

**Why 0.4.3.** Before that release several procedures read numbers back from their display form, rounded to the variable's print format, so inputs with more decimals than the format lost precision. The fix was written for Agentbox and merged into StatCraft as commit `cf1725d` (pull request 5); 0.4.3 is the first release with it. Results therefore differ from StatCraft 0.4.2 and earlier wherever that applied. Later releases exist and were not evaluated here.

**Check what matters.** The skill tells the assistant to recompute a small sample independently, to report sample sizes, effect sizes and assumptions with every test, and to treat an unavailable procedure as a limitation. Nothing here validates the engine's statistics against SPSS or another reference implementation beyond the engine's own tests.

**Not here.** StatCraft's desktop application, its MCP mode, which relays to that application while it runs, and any binary. The skill replaces the Agentbox skill of the same name, which used the same runner.

**Not run in this form.** The engine's tests, the runner's tests and the skill's example were run once on one Linux machine from the pinned archive. This repository's CI does not build the command, because the build needs the upstream archive. No workspace image carries it.

**Licence.** `SKILL.md` is `AGPL-3.0-only`, as the repository. `statcraft/references/spss-syntax.md` is StatCraft's text under MIT OR Apache-2.0; its notice and both licence texts are in the skill's directory. The command is MIT OR Apache-2.0 ([notice](../../commands/statcraft/NOTICE)).
