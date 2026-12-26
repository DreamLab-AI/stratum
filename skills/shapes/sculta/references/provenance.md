# Versions, licences and what was checked

## The engines

| Engine | Version | Licence | How it is obtained |
|---|---|---|---|
| Sculta, `github.com/wrong-nebula/sculta` | 0.5.1, commit `6b63c235f32a` | GPL-3.0-or-later | Built from source at that commit |
| Bob, `github.com/Bndrwe/bob` | 1.3, commit `f899abce6d7a` | MIT | The project's release binary, checked by SHA-256 |

The full commit ids and Bob's digest are in `pins.toml` of the `stratum-shapes` command, which
builds and checks both. This skill only tells an agent to run the two programs. Its wording is this project's own; the
commands and function names it uses are theirs.

**Bob is not verified against its source.** Building it needs Bazel and the Rattle compiler, which
this project has not set up. That is why the skill never runs `bob` directly.

To move either engine to a newer version, change the pin, repeat the comparison below and review
what changed. Do not use Bob's own installer: it follows its `main` branch and writes its own skill
file into the agent's configuration.

## What was run

On 25 December 2026, on Linux 7.3 x86-64 with 72 threads, with Sculta built from the pinned commit
and Bob 1.3 inside the sandbox:

| Script set | Scripts | Both engines build | Same parts, closed state, holes, pieces, volume and bounds |
|---|---|---|---|
| Bob's benchmark tasks | 32 | 32 | 30 |
| Bob's benchmark steps | 10 | 10 | 10 |
| Sculta's own test and benchmark scripts | 31 | 30 | 30 |
| Twelve parts written for this comparison | 12 | 12 | 12 |
| Bob's edge-case scripts | 177 | 94 | 81 |
| Bob's example scenes | 42 | 1 | 0 |

"Same" means both engines name the same parts, with volume within 1% and every bounding-box corner
within 1% of the part's largest side. The twelve parts are in the command's `tests/parts/`.

- **Benchmark tasks.** One differs on a subdivision surface (volume 0.607 in Sculta, 0.568 in Bob).
  In the other, Bob reports a part that Sculta folds into its parent.
- **Sculta's scripts.** The one neither engine builds is a deliberate syntax error among its fixtures.
- **Edge cases.** Sculta rejects 79 and Bob 41; many are degenerate cuts that leave nothing, which
  Bob builds as an empty part with a warning. Of the 94 both build, 13 differ: bevels, shells and
  intersections of tilted, mirrored or bevelled shapes (8), copies made with `inst()` or groups,
  which the engines name differently (3), one `deform` and one sliver a millionth of a unit thick.
- **Example scenes.** Sculta builds one of Bob's 42; the rest use functions only Bob has. That one
  differs by 1.2% in volume.

Every command in the skill was run, and the two example files rendered. Timings in the skill are
from this machine.

The sandbox was tested directly. A confined shell could not read or write a file outside the folders
it was given, list `/`, open an IPv4, IPv6 or Unix socket, signal its parent, or change the mode or
times of any file. It could still learn that a path exists and read its size and times. An
independent reviewer's probe also found it could change a file's mode, times and extended attributes
and create System V and POSIX message objects; those calls are now refused, and the mode and time
changes are tested.

## What was not checked

- Bob's binary against its source, as above.
- Any machine but this one: no aarch64, no kernel older than 6.12 (where the sandbox refuses to
  start, by design).
- Print or machining suitability of any part.
- Sculta's STEP output in CAD software. The export of the example bracket was read as text only:
  it holds six planes and eight cylindrical surfaces.
