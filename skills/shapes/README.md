# Module: shapes

| Skill | Use it to | Needs |
|---|---|---|
| `sculta` | Model watertight parts and small scenes from a short script, check them, and export GLB, STL, 3MF, OBJ, STEP, a preview and a three-view drawing; optionally render a lit picture | `sculta`; for the lit picture also `stratum-shape-render` and `bob` ([commands/shapes](../../commands/shapes/README.md)) |

This module is small on purpose: one 7 MB program with no Python and no GPU. It suits a default workspace image, where a full CAD toolchain does not.

**The two engines are other people's work.** Sculta is GPL-3.0-or-later and Bob is MIT. Neither is in this repository: [commands/shapes](../../commands/shapes/README.md) builds Sculta from a pinned commit and checks Bob's release binary by digest. The skill tells an agent to run them. Its wording is this project's own; the commands, function names and option names it uses are necessarily those of the two programs.

**Bob's binary is not verified against its source**, so the skill reaches it only through `stratum-shape-render`, which removes its network, keeps it off `PATH`, confines it to one private directory and writes no picture unless both engines report the same parts with the same measurements. Sculta alone is enough for everything except the lit render.

A step-through lesson about a part is the `visualize` skill, in the module of that name. It shows the part from the GLB that `sculta eval --out` writes, converted by `stratum-visualize glb convert`; `sculta` points at it in one paragraph. That was tried on the example bracket with Sculta 0.4.8-dev, older than the one pinned here, and the unit and axis of the file it writes rest on that one trial, not on the skill's text.

`sculta` was written for this repository in December 2026 and is not one of the 117 project skills that D29's register triages. Every command in it was run on 25 December 2026; [its provenance page](sculta/references/provenance.md) records the versions, the comparison of the two engines and what was not checked.

**Licence.** `AGPL-3.0-only`, as the repository.
