---
name: cad-print
description: "Slice STL and 3MF models offline with OrcaSlicer for FDM printing. Check printer presets and review G-code. Uploading files to a printer and starting prints are outside this workflow."
license: MIT
---

# Prepare a print job

Start from a finished model: this skill does not change geometry or check that a part can be made. Slice an STL or 3MF file; OBJ and AMF are also accepted, and a STEP file must be exported to one of these first. Use a dedicated offline workspace with trusted models, `stratum-slice`, and the OrcaSlicer release profiles that match the installed `orca-slicer`. Keep the printer disconnected. Never upload a job or initiate a print.

## Choose the exact presets

Confirm the printer model, installed nozzle, material, process and desired orientation with the operator. Run `stratum-skills check` and `stratum-slice --help`. The following example uses a Prusa MK4S and a mesh named `plate.stl`. Choose the actual setup for each job.

```sh
stratum-slice --list machine --match MK4S
stratum-slice --list process --match '@MK4S 0.4'
stratum-slice --list filament --match 'PLA @Prusa MK4S'
```

Provide the exact name or an explicit trusted JSON path. A name several files carry resolves to the one nearest the chosen printer's file and is refused only on a tie. Give a private preset a name no release preset uses, or pass its JSON path. The default release tree is /opt/stratum/bin/orca-profiles. To use private overrides, provide `--profiles /path/to/release/profiles --profiles /workspace/my-presets`. Include the full vendor tree first. Keep the version and inheritance of exported user profiles intact. Never modify a compatibility list to force a match. Profiles can contain executable printer instructions. Do not use credentials or post-processing scripts.

## Prepare and inspect

Use an output path that does not exist yet, inside an existing writable directory. Omit `--model plate.stl` to check profiles and export settings without slicing. Repeat `--filament` for multiple materials in their agreed order.

```sh
stratum-slice --printer 'Prusa MK4S 0.4 nozzle' \
  --process '0.20mm SPEED @MK4S 0.4' \
  --filament 'Generic PLA @Prusa MK4S' \
  --model plate.stl --out reviewed-plate
```

Read settings.json for the effective configuration and result.json, which OrcaSlicer writes, for what it reports about the run. Confirm material mapping, nozzle, temperatures, scale and usable bed area. Preview the actual toolpaths including supports, initial layer, tool changes, travel and custom start and end instructions. Automatic arrangement may move parts. State what remains unchecked when no preview is available. A successful slice does not establish physical suitability.

Hand the member the local paths to model.gcode.3mf and each plate_N.gcode. For a Bambu workflow, hand over the archive for review in the member’s compatible application. Leave device selection and submission to the operator. Keep configuration files and logs private.

A lesson that explains how the part works is the `visualize` skill's (module `visualize`). It shows the part from a GLB, which this skill does not write: take one from the skill that made the model, and the dimensions from that model. It reads no STL or 3MF and nothing of the sliced job.
