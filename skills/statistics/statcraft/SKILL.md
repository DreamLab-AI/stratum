---
name: statcraft
description: "Run SPSS-style statistics on local CSV, TSV, SAV and spreadsheet data. Compute descriptives, group comparisons, ANOVA, correlations, regression, crosstabs and reliability measures with the Rust StatCraft engine."
---

# Headless statistics

Use the project's precision-tested `statcraft-run` executable in the workspace containing the approved dataset. No desktop or remote service is required. Inspect the [syntax guide](references/spss-syntax.md) or run `statcraft-run commands` to check support for a procedure.

1. Define the unit of observation, inclusion criteria, groups and outcome. Inspect missing codes, duplicates, grouping, survey weights and variable types before choosing a test. Keep raw data unchanged.
2. Save the SPSS syntax as a project file. Each command ends with a full stop. Start with a descriptive check.

```sh
printf '%s\n' 'DESCRIPTIVES /VARIABLES=reading.' > summary.sps
statcraft-run run readings.csv summary.sps
```

The result is JSON. Compare the initial case and variable counts against the input. Check each procedure's valid and missing counts. A script may change its working dataset. For a workbook, specify `--sheet NAME`. Open only workbooks you trust, whatever their extension: a crafted one can stop the program or make it ask for unbounded memory. Review scripts before running them because file operations use the member's permissions: `GET FILE`, `SAVE OUTFILE`, `ADD FILES` and `MATCH FILES` take paths, and `RUN COMMAND`, `RUN` or `CALL` invokes any engine command by id with JSON parameters, including those that open, import, merge and save files.

3. Choose the method against the study design. For independent observations with two numeric group codes an example is `T-TEST GROUPS=grp(1 2) /VARIABLES=score.` State the assumptions and distinguish pooled from unequal-variance results. Report sample sizes, statistic, degrees of freedom where applicable, uncertainty, effect size and the test's limitations. A p-value alone is insufficient.
4. Preserve the script, input revision and raw JSON. Recalculate a small sample independently, especially with sub-cent precision. Do not round inputs to the display format. Treat unavailable tests or undefined values as limitations. Use a separate approved environment for mixed models, Bayesian or survival analysis.
