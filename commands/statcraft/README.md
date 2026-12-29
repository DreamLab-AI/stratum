# statcraft-run

Build in a trusted Linux build environment with Rust, Make, curl, tar and sha256sum. This directory carries a runner, a workspace manifest and a dependency lock; it holds no copy of the engine and does not change it. The Makefile verifies the SHA-256 of the upstream source archive before unpacking a fresh build directory. The engine is pinned to [StatCraft 0.4.3](https://github.com/kobaltgit/StatCraft/tree/a3ff3dde865faa6f8a32d51a4bebb9075b33bd49). It requires no desktop application and no running service. StatCraft is the work of its contributors, under MIT or Apache-2.0; see the [notice](NOTICE).

## Damaged or hostile spreadsheets

Open only workbooks you trust, whatever their extension: `.xlsx` and `.xlsm` as well as `.xls`, `.xlsb` and `.ods`. The engine at this release reads them with `calamine` 0.37, in which a crafted file can stop the program or make it ask for unbounded memory (RUSTSEC-2026-0436 and RUSTSEC-2026-0628, corrected in 0.39.0). The engine's own manifest asks for 0.37, so the lock file here cannot correct it; a later engine release can.

## Build and test

In this directory run the following.

```sh
make prepare
make test
make release
build/target/release/statcraft-run commands
```

`make prepare` downloads the archive from `codeload.github.com` once, and Cargo fetches the locked dependencies from crates.io unless they are cached; both happen at build time and the built command makes no network request. For a prefetched source run `make prepare ARCHIVE=/path/to/archive.tar.gz`. Use a fresh `BUILD` path for a new build and pass it to all three targets. Cargo honours `CARGO_TARGET_DIR` and can use a populated cache in offline mode. Install the resulting binary on the member PATH with the [notice](NOTICE) and upstream licences. Package only the runner and required notices. The source archive and Cargo dependencies stay in the build environment.

The runner was written for Agentbox, the system Stratum succeeds. 0.4.3 is the first StatCraft release whose procedures read stored values during computation and keep display formatting separate; that fix is upstream commit `cf1725d`, written for Agentbox, with regression tests for descriptive statistics, correlations and regression. The runner's own test parses fractional CSV observations through the executable and checks the mean. Keep that check when moving to a later engine release, and regenerate `Cargo.lock` and the skill's syntax reference with it.

See [the member workflow](../../skills/statistics/statcraft/SKILL.md). This repository's CI does not build this command, because the build needs the upstream archive; build and test it as above. The JSON dataset summary contains initial case and variable counts. The command does not include the input path in this summary. Result tables and diagnostics can still contain sensitive data.
