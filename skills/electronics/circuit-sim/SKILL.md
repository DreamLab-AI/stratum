---
name: circuit-sim
description: "Simulates an analogue or mixed circuit from a SPICE netlist with ngspice, run confined, and checks the result against stated bounds: operating points, frequency response, step and transient response, with `.measure` results such as corner frequency, gain, rise time, overshoot and ripple. Use before laying out a board to check a filter, divider, bias network, regulator loop or amplifier stage, or to compare a design against its requirement. Not for drawing schematics or laying out boards (a PCB skill), not for digital logic design, and not a substitute for measuring the built circuit."
---

# Circuit simulation

`stratum-spice` runs a netlist with ngspice and answers in JSON: every analysis, every `.measure`
result, ngspice's warnings and errors, and whether each bound you stated was met. It draws nothing.
A simulation tells you what an idealised circuit does; say that when you report a result.

**Never run `ngspice` directly, even for its help.** A netlist can run shell commands and read or
write any file, and a model file from a manufacturer is a netlist too. `stratum-spice` runs it with
no network, no other programs, and write access to one private directory only.

## The loop

1. State the requirement as numbers before writing anything: "corner between 1.5 and 1.7 kHz",
   "output between 3.2 and 3.4 V", "rise time under 250 µs".
2. Write the netlist to a file. Its first line is its title and is otherwise ignored; forgetting
   this loses your first component.
3. Add one analysis and a `.measure` line for each number in step 1.
4. Run it with a bound for each requirement:

   ```sh
   stratum-spice filter.cir --out results --expect corner=1500..1700 --expect gain1k=-2..-1
   ```

5. Read the exit status, then the JSON. 0: clean and every bound met. 2: the simulation failed, and
   `errors` says why. 3: it ran and a bound was not met, or names no result. 1: it could not start.
6. Read `warnings` even on success. ngspice ignores a line it cannot parse and carries on, so a
   mistyped component is a warning and a circuit missing that component. Use `--strict` once the
   netlist is settled, so that a warning fails the run.
7. Report the values found beside the bounds, the netlist's SHA-256 from the JSON, and what the
   model leaves out (see [limits](#what-a-simulation-does-not-tell-you)).

## A netlist in one screen

```spice
RC low-pass, 1 kilohm and 100 nF: corner at 1.59 kHz
V1 in 0 dc 0 ac 1
R1 in out 1k
C1 out 0 100n
.ac dec 20 10 100k
.measure ac corner when vm(out)=0.7071
.measure ac gain1k find vdb(out) at=1k
.end
```

- Node `0` is ground. Every node needs a DC path to it.
- Suffixes: `f p n u m k meg g`. `M` is milli, not mega: write `1meg`. Letters after the suffix
  are ignored, so `100nF` and `10kohm` are fine. `F` alone is femto: one farad is `1`, not `1F`.
- Sources: `dc 5`, `ac 1` (the stimulus of an `.ac` analysis), `pulse(low high delay rise fall
  width period)`, `sin(offset amplitude frequency)`.
- Names are case-insensitive, and results come back in lower case: `v(out)`, `i(v1)`.

This file is [examples/rc-lowpass.cir](examples/rc-lowpass.cir). With ngspice 47 it reports
`corner` 1591.79 and `gain1k` -1.44507, against 1591.5 Hz and -1.445 dB by hand.

## Analyses and what to bound

| Question | Analysis | Bound on |
|---|---|---|
| What are the DC voltages and currents? | `.op` | A quantity by name: `--expect "v(out)=2.49..2.51"`, `--expect "i(v1)=..-0.0002"` |
| How does it respond across frequency? | `.ac dec 20 10 100k` | A `.measure ac` result |
| How does it respond in time? | `.tran 5u 2m` (step, stop) | A `.measure tran` result |
| How does a DC output follow an input? | `.dc V1 0 5 0.1` | A `.measure dc` result |

A current through a voltage source is positive into its `+` terminal, so a supply delivering
250 µA reads `i(v1)` = -0.00025.

Measurements that were run here and returned the expected value:

```spice
.measure ac corner when vm(out)=0.7071
.measure ac f3 when vdb(out)=-3
.measure ac gain1k find vdb(out) at=1k
.measure ac phase1k find vp(out) at=1k
.measure ac peak max vdb(out)
.measure tran trise trig v(out) val=0.1 rise=1 targ v(out) val=0.9 rise=1
```

`vm` is magnitude, `vdb` decibels, `vp` phase in radians. Other forms (`avg`, `rms`, `pp`, `integ`,
`param`) are in the ngspice manual and were not run for this skill: check their result against a
hand estimate the first time you use one.

**One analysis in a netlist you measure.** ngspice evaluates `.measure` lines for the last
analysis only. With `.ac` and `.tran` in one file, the `.measure ac` lines produce nothing, and a
bound on one of them fails with `"value": null`. Use a file for each analysis; they can share a
circuit through `.include`.

[examples/rc-step.cir](examples/rc-step.cir) measures a rise time (219.7 µs found, 2.2 RC = 220 µs
by hand) and [examples/divider.cir](examples/divider.cir) is an operating point with no
`.measure` at all.

## Models

A real diode, transistor, op-amp or regulator needs its model: a `.model` line or a `.subckt` from
the manufacturer. Put model files in a directory and name it:

```sh
stratum-spice stage.cir --include models
```

with `.include opamp.lib` in the netlist. ngspice can read only the directories named with
`--include`; a model path anywhere else fails with "Permission denied" or "Could not find include
file", by design. Read a downloaded model before using it, as you would a script: note which
package and temperature it describes and whether it is a full or a simplified model. Never invent
model parameters. If the person has no model, say the stage was simulated with an ideal or generic
part and that the result is indicative only.

## Tolerances

One run uses nominal values. Before saying a requirement is met, run the corners that matter: for a
divider, both resistors at opposite ends of their tolerance; for a filter, R and C both high and
both low. Write each corner as its own netlist, or give values with `.param` and change one line.
Report the worst case, not the nominal one.

## Reading a failure

| What the JSON says | Usual cause |
|---|---|
| `singular matrix`, `no DC path to ground` | A floating node. Add the missing connection, or a large resistor to ground if the node is meant to float |
| `Timestep too small` | A discontinuity or an ideal switch. Give sources a rise time, add a small series resistance, or shorten the step |
| A warning that a line "is not a valid … instance line" | A missing value or node on that line |
| `"value": null` on a bound | The `.measure` belongs to an analysis that is not the last one, or its condition was never reached |
| `stopped after N seconds` | The stop time is far longer than the step needs. Shorten it, or raise `--timeout` if the run is really that long |
| `Permission denied` | The netlist reached for a file or a program outside what it was given |

A netlist with its own `.control` section is run as written, and if one of its commands fails
ngspice stops. Prefer plain analysis and `.measure` lines: they are what this command checks.

**Read a netlist you did not write before trusting its result.** The values are whatever ngspice
printed, and a `.control` section can print lines that look like measurements. The sandbox keeps a
netlist from harming the workspace; it does not make its numbers true. If a netlist from elsewhere
has a `.control` section, say so in your report, or remove the section and rerun.

## Results on disk

With `--out DIR`: `summary.json` (the same JSON), `run.log`, `run.raw` (ngspice's ASCII results)
and one CSV for each analysis, such as `ac-analysis.csv` or `transient-analysis.csv`. An AC table
has the frequency and, for each quantity, `.re` and `.im` columns. Other files a netlist writes are
not kept. To show a waveform, plot the CSV with a plotting skill; this one makes no pictures.

## What a simulation does not tell you

- Layout: track resistance and inductance, coupling, ground bounce and return paths.
- Parts as built: tolerance beyond the corners you ran, temperature, ageing, and anything a
  simplified model leaves out.
- Whether the netlist matches the schematic. If a board skill exported the netlist, say so; if you
  wrote it by hand, say that.

Say which of these apply. A simulated margin is a reason to build, not evidence that the built
circuit meets its requirement.

## If the command is missing

`stratum-spice: no ngspice at …` means the workspace image has the command without its simulator.
Tell the person: the node administrator stages both from `commands/electronics` in the Stratum
repository. Do not look for another ngspice to run.

[What was run for this skill](references/provenance.md).
