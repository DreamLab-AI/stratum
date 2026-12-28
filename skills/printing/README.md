# Module: printing

| Skill | Use it to | Needs |
|---|---|---|
| `cad-print` | Choose printer, process and filament presets, slice an STL, 3MF, OBJ or AMF offline for FDM printing, and review the settings and G-code | `stratum-slice` ([commands/slicer](../../commands/slicer/README.md)); OrcaSlicer 2.5.4 with its full profile tree |

This is the first skill of a 3D printing bundle. It prepares a job and stops there: it never uploads a file to a printer or starts a print, and the workspace it runs in should have no route to one.

**Not here yet.** Print orientation and support advice, material selection, resin printing, checking a part for printability before slicing, printer farm queues and monitoring a running print. A part's shape and its manufacturability checks belong to a modelling skill; this module starts from a finished mesh. A lesson that explains how a part works belongs to the `visualize` skill, in the module of that name, which shows a part from a GLB and reads no STL or 3MF; `cad-print` says so in a closing paragraph added here on 28 December 2026 and not in text-to-cad.

**Needs.** OrcaSlicer is a native desktop application with a large library set. It is not in this repository: [commands/slicer](../../commands/slicer/README.md) stages one exact release, checked by digest, into a workspace image layer.

**Not run in this form.** The command's profile tests pass here. Slicing itself needs OrcaSlicer 2.5.4, which the workspace this was published from does not have; in the private project it came from, the slicer test and a check of the staged image passed on 17 December 2026. Neither has been repeated on the files as published.

**Licence.** `cad-print` adapts the print skill of text-to-cad v0.11.8 and keeps its MIT licence in its directory (`LICENSE`), with the copyright holder as that release names it, Thompson Labs LLC.
