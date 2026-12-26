# Module: electronics

| Skill | Use it to | Needs |
|---|---|---|
| `circuit-sim` | Simulate a circuit from a SPICE netlist and check operating points, frequency response and transient response against stated bounds | `stratum-spice` and the ngspice it stages ([commands/electronics](../../commands/electronics/README.md)); Linux 6.12 or newer |

This is the start of an electronics bundle. It covers the step before layout: does the circuit, as drawn, meet its numbers.

**Board work is in the module `cad`.** Its skill `cad-pcb` creates, edits, checks and exports KiCad schematics and boards. It stays there because it drives the same pinned toolchain as the other CAD skills, and a store can select both modules.

**ngspice is other people's work** and is not in this repository: [commands/electronics](../../commands/electronics/README.md) builds one release from source, checked by digest. A netlist can run shell commands and read or write any file, so the skill reaches ngspice only through `stratum-spice`, which removes its network, keeps it off `PATH` and confines it to one private directory.

## Where this runs

In the workspace image, as a layer, beside the member's project files. The three other places an add-on can live were considered:

| Place | Why not, for this |
|---|---|
| A sidecar | A sidecar receives no workspace, so it cannot see the netlist or write results beside it. A sidecar suits a tool kept ready between calls behind an interface; a simulation is a short run on local files |
| A job | Right for a long batch on granted input, such as a Monte Carlo sweep. Not built; a single run takes milliseconds to seconds |
| An operator provider | For a resource shared across members, such as a GPU. Nothing here is shared |

**Tools that need a screen are not here.** KiCad's schematic and board editors, a waveform viewer and an interactive router all need a display, and Stratum has no route today that shows a member a graphical application: window views carry terminal windows, and the design for a member's browser on a virtual display is not agreed or built. When such a route exists, a graphical electronics tool belongs behind it as its own add-on, not in this layer. Until then everything in this module is batch: numbers, tables and a pass or fail.

**Python.** Nothing in this module needs Python. The board toolchain in `cad` does, at one exact CPython version with pinned wheels, and keeps that in its own environment so that it does not constrain the workspace's Python.

**Not here yet.** Parts search with live price and stock (it needs approved outbound destinations, so it would be a sidecar), a bill-of-materials check, firmware builds, flashing and instrument capture (Stratum has no contract for USB or serial devices), autorouting, and tolerance sweeps as a job.

**Not run on a host.** Every command in the skill was run on 25 December 2026 in the workspace this was written in, against ngspice 47 as the staging script built it. No workspace image has been built with it and no member has used it. [The skill's provenance page](circuit-sim/references/provenance.md) lists what was and was not checked.

`circuit-sim` was written for this repository in December 2026 and is not one of the 117 project skills that D29's register triages.

**Licence.** `AGPL-3.0-only`, as the repository.
