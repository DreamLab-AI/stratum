# What was run for this skill

Written for this repository on 25 December 2026. It is not adapted from another skill.

| Item | Checked |
|---|---|
| ngspice | Release 47, built on that day by `commands/electronics/stage.sh` from the archive with SHA-256 `894e6496…f675f`, on Linux 7.3 x86-64 |
| The three examples | Run through `stratum-spice`; they are also the circuits its tests simulate |
| `corner`, `gain1k` | 1591.79 Hz and -1.44507 dB, against 1591.5 Hz and -1.445 dB by hand for 1 kΩ and 100 nF |
| `trise` | 219.7 µs, against 2.2 RC = 220 µs |
| Divider | `v(out)` 2.5 V and `i(v1)` -250 µA |
| The measurement forms listed in the skill | Each run once on the RC low-pass: `f3` 1587.78 Hz, `peak` -0.00017 dB, `phase1k` -0.561 rad (-32.1°, as by hand) |
| The last-analysis rule | Observed: with `.ac`, `.op` and `.tran` in one file only the `.measure tran` result was reported |
| Confinement | A netlist that used `shell`, output redirection, `write`, `wrdata` and `source` on paths outside its scratch directory wrote none of them and read none; an `.include` of a file outside a named directory failed |
| A model from an included file | One generic diode model written for the test |

Known and not prevented: a netlist's own `.control` section can print lines that are read as
measurements. The skill says to read such a netlist first.

Not checked: any manufacturer's model library; subcircuits; digital and mixed-signal (XSPICE)
devices, which are built in but were not simulated; the measurement forms the skill names as not
run; `.dc`, `.noise` and other analyses beyond `.op`, `.ac` and `.tran`; a netlist exported from a
schematic by a board tool; aarch64. The failure table's first two rows are ngspice's documented
messages and were not provoked here.
