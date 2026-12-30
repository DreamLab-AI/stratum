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

The result is JSON. Compare the initial case and variable counts against the input. Check each procedure's valid and missing counts. A script may change its working dataset. For a workbook, specify `--sheet NAME`. Run a workbook you do not trust, whatever its extension, under a limit on memory and time, such as `(ulimit -v 2000000; timeout 60 statcraft-run run data.xlsx summary.sps)`: a small file can describe a very large grid. `ADD FILES` and `MATCH FILES` read their workbook twice, so a large one needs about twice the time. Look at the initial counts and the missing counts of a workbook before using its results, since a cell with an error is a missing value. Run `CODEBOOK` on a workbook too: a column of numbers shown as `String` was read as dates, which an unquoted unit in its number format causes (`0 kg`, `0 mg`). Sorting, matching, filtering, binning and replacing missing values then go wrong without an error. Make a number of it first, as in `COMPUTE mass_n=mass.`, and use the new variable. `statcraft-run` warns of each such column on standard error (after 20 in one file, of the number of the others), for the data file and for a workbook that the script opens, and gives the line to use: read standard error even when the run succeeds, and do not discard it or mix it into the JSON. A real date gives the same warning. Review scripts before running them because file operations use the member's permissions: `GET FILE`, `SAVE OUTFILE`, `ADD FILES` and `MATCH FILES` take paths, and `RUN COMMAND`, `RUN` or `CALL` invokes any engine command by id with JSON parameters, including those that open, import, merge and save files.

3. Choose the method against the study design. For independent observations with two numeric group codes an example is `T-TEST GROUPS=grp(1 2) /VARIABLES=score.` State the assumptions and distinguish pooled from unequal-variance results. Report sample sizes, statistic, degrees of freedom where applicable, uncertainty, effect size and the test's limitations. A p-value alone is insufficient.
4. Preserve the script, input revision and raw JSON. Recalculate a small sample independently, especially with sub-cent precision. Do not round inputs to the display format. Treat unavailable tests or undefined values as limitations. Use a separate approved environment for mixed models, Bayesian or survival analysis.
