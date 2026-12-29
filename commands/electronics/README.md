# electronics

`stratum-spice` runs a SPICE netlist with [ngspice](https://ngspice.sourceforge.io/) inside a sandbox, reports the results as JSON and checks stated bounds on them. The skill `circuit-sim` in the module [electronics](../../skills/electronics/README.md) drives it.

## Why a sandbox

A netlist is a program. Its `.control` section can run shell commands, read any file and write any file, and model files downloaded from a manufacturer are netlists too. `stratum-spice` therefore never runs ngspice directly. Through [stratum-sandbox](../sandbox/README.md), ngspice:

- reads the netlist (a copy), its own code models, the system's shared libraries and any directory named with `--include`, and nothing else;
- writes only to a private scratch directory that is removed afterwards;
- cannot start another program, so `shell` and `system` fail;
- has no network.

Only the log, the results file and the tables `stratum-spice` derives from it are copied out. Other files a netlist writes stay in the scratch directory and are lost.

**What the sandbox does not do.** A confined program can still ask whether a path exists and read its size, owner and times. It can read the system's library directories (`/lib`, `/lib64`, `/usr/lib`, `/usr/lib64` and, where present, `/nix/store`), the loader's cache `/etc/ld.so.cache` and `/proc/meminfo`. It keeps any file descriptor the caller left open and inheritable. There is no memory limit and no CPU limit beyond the timeout. If the box cannot be applied in full, ngspice is not started and the command exits 1.

**The sandbox entry point is internal.** The command re-runs itself with a first argument of `__jail`. That entry starts only this installation's ngspice and refuses anything else. A netlist literally named `__jail` must be given as `./__jail`.

## Use

```sh
stratum-spice filter.cir --out results --expect corner=1500..1700
```

| Option | Meaning |
|---|---|
| `--out DIR` | Write `run.log`, `run.raw` (ASCII), one CSV for each analysis and `summary.json` into `DIR`, replacing files of those names. Anything else of those names, such as a named pipe, is refused and not waited for |
| `--include DIR` | A directory of model files that `.include` and `.lib` lines may read. Repeatable. A path with spaces, quotes or brackets is refused |
| `--expect NAME=LOW..HIGH` | A bound the result must meet; `LOW..` and `..HIGH` leave one side open. `NAME` is a `.measure` result, or a quantity of an operating point such as `v(out)`. Repeatable |
| `--timeout SECONDS` | Stop the run after this long. Default 60 |
| `--max-file-mib MIB` | The largest file the run may write. Default 256 |
| `--strict` | Treat any warning from ngspice as a failure |

The JSON is printed before `DIR` is written. It has `ok`, the ngspice version, a SHA-256 of the netlist, each analysis with the smallest, largest and final value of every quantity (the modulus for an AC analysis), the measurements, each bound with the value found, and ngspice's warnings and errors.

| Exit status | Meaning |
|---|---|
| 0 | The run was clean and every bound was met |
| 1 | It could not start: a usage error, no ngspice, an unreadable netlist, or a sandbox the kernel refused. Or the JSON could not be printed, and then `DIR` is not written; or `DIR` could not be written after it |
| 2 | The simulation failed: ngspice reported an error, produced no analysis, or ran out of time. The JSON says why |
| 3 | The simulation ran and a bound was not met, or names no result |

**The results are what ngspice printed.** Measurements are read from its log and quantities from its results file. A netlist's own `.control` section can print lines that look like measurements, or write a results file of invented values, and a bound would then pass. The box protects the workspace from a netlist; it does not make a netlist honest. Trust a result only for a netlist you wrote or read. A `.control` section in an included model file did not run when this was tried.

Two behaviours of ngspice to know:

- **Measurements are evaluated for the last analysis only.** A netlist with `.ac` and `.tran` reports only the `.measure tran` lines. Put one analysis in a netlist you measure.
- **A netlist with its own `.control` section** is run as written. If that section runs an analysis, `stratum-spice` does not run it again. If one of its commands fails, ngspice stops and the run is reported as failed.

## Where ngspice comes from

ngspice is not in this repository. `stage.sh` downloads the release named in `pins.toml`, checks its SHA-256, and builds it without X11, readline or OpenMP:

```sh
sh commands/electronics/stage.sh "$OUT"
cargo build --release --locked --manifest-path commands/electronics/Cargo.toml
install -m 0755 commands/electronics/target/release/stratum-spice "$OUT/bin/"
```

That leaves `OUT/bin/stratum-spice`, ngspice and its code models under `OUT/libexec/stratum-electronics/ngspice`, and its licence, a build note and the source archive under `OUT/share/doc/ngspice`. Copy `OUT` into a workspace image at `/usr/local`. ngspice is kept off `PATH` on purpose. `stratum-spice` finds it beside itself, or at `$STRATUM_NGSPICE` (with `$STRATUM_NGSPICE_MODELS` for the code model directory if it is not `../lib/ngspice` from the binary); it never looks on `PATH`.

**One addition to the build.** ngspice copies its input into a temporary file at every start, and the C library makes that file in `/tmp` and nowhere else. Opening `/tmp` to the confined program would let a netlist read and change other programs' temporary files. Instead `stage.sh` links [`tmpfile-shim.c`](tmpfile-shim.c), fifteen lines that make the file in `$TMPDIR`, through the linker option `--wrap=tmpfile`. The ngspice sources are not changed. A distribution's ngspice, which lacks this, fails to start under `stratum-spice` with `tmpfile(): Permission denied`.

Building needs `curl`, `tar`, `sha256sum`, a C and C++ compiler and `make`, and takes about four minutes on a large machine. Running needs Linux 6.12 or newer with Landlock enabled.

## What has no display

This command is batch only: no schematic editor, no waveform viewer and no plots. A table of numbers and a pass or fail is what an agent can check. Drawing waveforms from the CSV is left to a plotting skill. Tools that need a screen, KiCad's editors among them, are not provided; see the [module page](../../skills/electronics/README.md#where-this-runs).

## Check

```sh
cargo test --locked --manifest-path commands/electronics/Cargo.toml
```

runs the parser tests and the tests that need no simulator. With a staged ngspice:

```sh
STRATUM_NGSPICE="$OUT/libexec/stratum-electronics/ngspice/bin/ngspice" \
  cargo test --locked --manifest-path commands/electronics/Cargo.toml -- --include-ignored
```

adds eight tests that simulate the circuits in `tests/circuits`, among them a netlist that tries to write and read outside its scratch directory. Adding `--features open-jail` adds three probes of the sandbox with a shell; never install a binary built with that feature.

## Licence

`AGPL-3.0-only`, as the repository. ngspice keeps its own licences, mostly BSD-3-Clause with LGPL and other parts as its `COPYING` lists; see [NOTICE](NOTICE). `publish = false`: the command is useful only beside the simulator its script stages.
