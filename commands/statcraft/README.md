# statcraft-run

Build in a trusted Linux build environment with Rust, Make, curl, tar and sha256sum. This directory carries a runner, a workspace manifest and a dependency lock; it holds no copy of the engine. It changes one line of the engine's manifest, to use a later spreadsheet reader, and none of its Rust source. The Makefile verifies the SHA-256 of the upstream source archive before unpacking a fresh build directory. The engine is pinned to [StatCraft 0.4.3](https://github.com/kobaltgit/StatCraft/tree/a3ff3dde865faa6f8a32d51a4bebb9075b33bd49). It requires no desktop application and no running service. StatCraft is the work of its contributors, under MIT or Apache-2.0; see the [notice](NOTICE).

## Damaged or hostile spreadsheets

The engine at this release asks for `calamine` 0.37, in which a crafted workbook under any extension can stop the program or make it ask for unbounded memory (RUSTSEC-2026-0436 and RUSTSEC-2026-0628). `make prepare` changes that one line to 0.41, and the lock file pins 0.41.0. The files that did this in the tests here now end in an error, as the data file and through `data.import_excel`, `ADD FILES` and `MATCH FILES`.

Still set a limit on memory and time for a workbook you do not trust. A small file can describe a large grid: `calamine` refuses one of more than 100 million cells, and a 5 KB `.xlsx` just below that made this command use 5.3 GB, a 591-byte `.ods` 8.6 GB. A run that meets the limit ends without a result, so check its exit status:

```sh
(ulimit -v 2000000; timeout 60 statcraft-run run readings.xlsx summary.sps)
```

`calamine` 0.41.0 was chosen over 0.39.0, the first with both corrections, because on the 239 workbooks that its project tests with, 0.39.0 still stopped on eleven and 0.40.0 on ten, and 0.41.0 on none.

### What reads differently from the engine as released

Ordinary workbooks in the five formats read the same, value by value. These do not:

| Workbook | With 0.37 | Now |
|---|---|---|
| `.ods` written by Excel, a cell with an error | The text of the error, which makes its column a text | Missing |
| `.ods`, an error that has no Excel name, such as `Err:509`, or a localised one | The same, if the file holds the text | Missing |
| `.ods`, a tab or line break inside a cell | Dropped | Kept, in a column name as `_` |
| `.ods` with white space between the cells of a row | Refused | Read |
| `.xlsx`, `.xlsm`: a value in a CDATA section | Missing or cut short: 42 could read as 4 | Read |
| `.xlsx`, `.xlsm`: a newer error such as `#SPILL!`, or a number padded with spaces | The sheet is refused | Missing, and the number |
| `.xlsx`, `.xlsm`: an escape such as `_xFFFE_` in a text | Left as written | The character |
| `.xlsx`, `.xlsm` whose main part has another name, `.xlsb`, `.xlsm` with a macro sheet, or `.xls` with a `WORKBOOK` stream | Refused | Read |
| `.xlsb`: cells in short records | Missing | Read |
| `.xlsb`: a formula whose result is an error | Left out, so a last column of them was absent | Missing |
| `.xlsb`: a date without a time, stored as an integer | A number | A date |
| `.xls`: a number format under an id that Excel reserves | Read as the reserved one, so a number could be a date | The file's own format |
| `.xls`: a text in an older code page | Wrong characters, or a NUL after each | Read |
| `.xls`, `.xlsb`: a text that begins with a byte order mark | Without it, or garbled | With it |
| Any: a number format of a weekday or an era alone (`aaa`, `e`, `g`, `bb`), or with `_`, `\` or `*` in quotes | Date and number confused | As Excel does |
| Any: an unquoted unit or currency that contains `g`, `b` or `e`, as in `0 g`, `0 kg`, `0 ng` or `EUR 0` | A number | A date, so a text |
| Zip-based, with names that differ between its two lists of files | Read | Refused |
| Two cells too far apart | The program stops | Refused |

A date reaches the engine as the text of its serial number. `DESCRIPTIVES`, t-tests, `ONEWAY`, `CORRELATIONS` and `REGRESSION` give the same result for either reading. Others do not, and most say nothing: `FREQUENCIES` gives no quartiles, `SORT CASES` sorts as text (10 before 9), `MATCH FILES` finds no equal key, `FILTER` can keep other cases, and replacing missing values, time series and binning give only missing values. K-means, survival procedures and `WEIGHT` stop with an error. `CODEBOOK` shows such a variable as `String`; `COMPUTE mass_n=mass.` makes a number of it.

So the command warns. For each column that holds only such texts, it writes one line on standard error, with the file, the column and the syntax that makes a number of it under a name that is free. After 20 columns of one file it gives only the number of the others: `CODEBOOK` shows each as `String`. A column name of more than 64 characters is cut short in the warning, and the syntax then goes by the place of the column and gives it a short name. The command warns for the data file and for a workbook that a script opens with `data.import_excel`, `ADD FILES` or `MATCH FILES`; for the last two it reads the workbook a second time, which takes as long again. A real date gives the same warning, and its number is its serial number. The result on standard output and the exit status do not change, so a program that reads the result must also look at standard error. A column that also holds a word gives no warning: it was a text before as well. Nor does a date in an `.ods` file, which arrives as `2023-03-15`.

The list comes from `calamine`'s changelog from 0.38.0 to 0.41.0 and from every cell of those 239 workbooks and four more, read with both versions. Formulas, styles, pivot tables and VBA changed too, and this command does not read them.

### When the engine moves

`make prepare` stops if the line it changes is not in the archive exactly once. When a StatCraft release asks for `calamine` 0.41 or later, drop the change: the Makefile says which lines.

## Build and test

In this directory run the following.

```sh
make prepare
make test
make release
build/target/release/statcraft-run commands
```

`make prepare` downloads the archive from `codeload.github.com` once, and Cargo fetches the locked dependencies from crates.io unless they are cached; both happen at build time and the built command makes no network request. For a prefetched source run `make prepare ARCHIVE=/path/to/archive.tar.gz`. Use a fresh `BUILD` path for a new build and pass it to all three targets. Cargo honours `CARGO_TARGET_DIR` and can use a populated cache in offline mode. Install the resulting binary on the member PATH with the [notice](NOTICE) and upstream licences. Package only the runner and required notices. The source archive and Cargo dependencies stay in the build environment.

The runner was written for Agentbox, the system Stratum succeeds. 0.4.3 is the first StatCraft release whose procedures read stored values during computation and keep display formatting separate; that fix is upstream commit `cf1725d`, written for Agentbox, with regression tests for descriptive statistics, correlations and regression. The runner's own tests parse fractional CSV observations through the executable and check the mean, and read workbooks in the five formats that they build themselves. Keep that check when moving to a later engine release, and regenerate `Cargo.lock` and the skill's syntax reference with it.

See [the member workflow](../../skills/statistics/statcraft/SKILL.md). This repository's CI does not build this command, because the build needs the upstream archive; build and test it as above. The JSON dataset summary contains initial case and variable counts. The command does not include the input path in this summary. Result tables and diagnostics can still contain sensitive data.
