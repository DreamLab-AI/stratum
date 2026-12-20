# stratum-animate

The interactive player for [`stratum-animation`](stratum-animation.md)'s scenes, and its binary, `stratum-animate`. Unpublished (`publish = false`): it is built from this repository, first in a tag at `v0.1.0-alpha.30`. It plays in a terminal or writes an asciicast v2 recording, and it reads host telemetry for the federation scene.

From a checkout, `deploy/workspace/stratum-animate` runs it through `cargo run --locked --release`. The workhorse workspace image can carry the compiled binary (`stratum-skills bundle … --binary <stratum-animate>`; see [the deployment guide](../../deploy/README.md) and [workspace defaults](../guides/workspace-defaults.md#terminal-animations), which shows how to add it as a member tab).

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-animate [federation\|voice\|terrain]` | `--telemetry <dir>` (default `/run/telemetry`); `--expect <HOST>` (repeatable); `--fps <n>` (1 to 24, default 10); `--cast <FILE>`; `--seconds <n>` (1 to 300, default 16, used only with `--cast`) | Plays the scene (default `federation`) in the terminal until it is stopped. With `--cast`, writes a recording instead and exits. |

**Playing.** Standard input and output must both be terminals, or it refuses with `use a terminal or --cast FILE`. It switches to the alternate screen in raw mode with the cursor hidden, and restores all three on exit, including on an error. SIGTERM and SIGHUP stop it cleanly. The keys:

| Key | Effect |
|---|---|
| `1`, `2`, `3` | Federation, voice, terrain; the scene starts again from time 0 |
| `v` | In the voice scene, the next pose, held; reaching `Delighted` starts its orbit from the beginning |
| Space | Pause or resume |
| `q`, Ctrl-C | Quit |

The scene is centred in the terminal, and only rows that changed are redrawn; a change of terminal size redraws the whole screen. Inside `tmux` (when `TMUX_PANE` is set) it asks `tmux` once a second, with a one-second `timeout`, whether its window is active and its session attached. While it is not, time stands still and nothing is drawn, so a hidden tab costs almost nothing. A failed check counts as visible.

**Recording.** `--cast FILE` creates the file and refuses one that exists (`File::create_new`). It writes an asciicast v2 header for a 100 by 32 terminal, then `seconds × fps` output events at `i / fps` seconds, each the escape sequences that redraw the rows that changed. The federation scene's telemetry is read once, at the start. No terminal is needed.

## Telemetry

For the federation scene it reads `<telemetry>/<host>.json`, every two seconds while playing. Inside a workspace that directory is the host's telemetry directory, which the runner mounts read-only at `/run/telemetry` and [`stratum-telemetry`](stratum-telemetry.md) fills.

A file is used only if all of these hold, and otherwise skipped without a message:

- It is a regular file, not a symbolic link, with the extension `.json`.
- Its name before `.json` is a plain host alias: 1 to 63 ASCII letters, digits, `_`, `.` or `-`. `--expect` takes the same form.
- It is at most 64 KiB.
- It is JSON with `"v": 1` and `snapshot.cpu_pct` and `snapshot.mem_pct` numbers from 0 to 100.

The sample's age is the time since the file was last modified. Hosts are sorted by name. Each `--expect` host that has no usable file is added after them, once, with no sample, and the scene shows it as `awaiting frame`.

## What it deliberately does not do

- No network, no signing and no node access: it reads only the telemetry directory.
- It does not decide what a stale or missing host means: the renderer marks a sample older than 330 seconds `STALE`.

## Tests

`cargo test -p stratum-animate`: a recording at 4 frames a second for one second has the version 2 header, events at 0, 0.25, 0.5 and 0.75 seconds and the voice scene, and a second run onto the same file fails (`tests/cast.rs`); the telemetry reader keeps a valid file, skips a malformed one, an out-of-range one, one with a control character in its name and a symbolic link, and adds an expected host once (`src/telemetry.rs`); `v` from `Speaking` gives `Delighted` and starts its orbit at zero (`src/main.rs`). The example `tour` prints deterministic frames with synthetic hosts for the repository's preview images (`assets/tour/render-terminal.py`).
