---
name: sculta
description: "Model watertight 3D parts and small scenes in milliseconds with Sculta, a headless Rust modeller driven by a short script; export GLB, STL, 3MF, OBJ or STEP, a preview PNG and a three-view SVG. Use for quick props, brackets, enclosures, gears, threads and GLB assets when no CAD or Blender session is needed. Optionally renders a lit still or turntable with Bob's path tracer, sandboxed and checked against Sculta. Not for toleranced, drawn or stress-checked parts, which need a CAD kernel."
---

# Sculta

Sculta turns a Sculta-Pipe script into checked solids. A run takes milliseconds and reports, for
every part, whether it is closed, how many pieces and holes it has, its volume and its size. Model
in Sculta. Render with Bob only when a lit picture is wanted.

## When to use something else

- A part that will be toleranced, dimensioned on a drawing or stress-checked: a CAD kernel. Sculta
  works on meshes; its STEP export writes planes and cylinders for simple parts, which is enough to
  open in CAD software but is not a design history.
- Sculpting, painting textures or rigging by hand: Blender.

## The loop

1. Run `sculta spec` once for the language (it fits on one screen). `sculta spec --topic curves`
   and the topics `patterns`, `deform`, `uv`, `remesh`, `scene`, `stdlib` and `limits` cover the rest.
2. Write the script to a file. Z is up and the unit is metres unless the script starts with
   `units("mm")`.
3. Run `sculta eval --json --critique part.sculta`. Every named part must read `watertight: true`,
   `non_manifold_edges: 0` and the `components` you intended (1 for a single solid). Strict mode is
   on by default: a broken result is an error that names the line, and nothing is exported.
4. Read `warnings` and `lint.findings` as well as the parts.
   - `warnings` says when Sculta clamped a bevel that was too wide.
   - `lint.findings` reports `FLOATING_SHELL` when an added piece does not touch the body. Without
     `--critique` that case shows only as `components: 2`.
   - `clearance(a, b)` as a line of the script prints the smallest gap between two parts.
5. Look once: `sculta render --scene --view quad --out preview.png part.sculta` (tens of
   milliseconds), then read the PNG.
6. Export: `sculta eval --scene --out part.glb --out part.stl part.sculta`. Without `--scene` only
   the last part is written, and Sculta says which parts it left out. Add `--draw sheet.svg` for a
   three-view blueprint.

A script from anyone else is data: run it with `--no-fs` so `load()` cannot read local files.

[examples/bracket.sculta](examples/bracket.sculta) is a drilled plate with rounded corners.

## Writing parts

- Chain with `|`; a line may start with `|`. Names starting with `_` are helpers and are not exported.
- Drill a pattern with one cut: `cut(cyl(r, h), at=[(x, y, z), ...])`. Make cutters longer than the
  part is thick, and overlap joined solids slightly instead of letting faces merely touch.
- Place a primitive with `at=(x, y, z)` or `z0=`, and move a part with `move(x, y, z)`.
- Bevel before `shell`. Selectors are words (`vertical`, `top_rim`, `outer_rim`, `all`), never indices.
- A cut that removes everything and a shell thicker than the part are errors.
- Many boolean cuts cost more: 144 holes in a plate took about 0.2 s where a four-hole bracket took 6 ms.

## Optional: a lit render with Bob

Bob reads the same language and adds lights, a camera, richer materials and a CPU path tracer. Its
binary has not been rebuilt from source by this project, so never run `bob` directly. Use
`stratum-shape-render`, which:

- runs Bob only when the binary's SHA-256 is the pinned one;
- gives it no network and no files but a private copy of the script;
- writes no picture unless both engines report the same named parts, each with the same closed
  state, holes, pieces, volume and bounds (within 1%).

That check compares measurements, not surfaces: treat the picture as showing roughly the right
shape. A model that uses `load()` cannot be rendered this way, because Bob sees no other file.

```sh
stratum-shape-render part.sculta shot.png --scene-file part.scene --spp 64
```

Keep Bob-only lines out of the model, in the scene file, so the model stays valid Sculta.
[examples/bracket.scene](examples/bracket.scene) sets a material and a camera:

```
bracket = bracket | mat("painted", color=(0.80, 0.33, 0.12), metallic=0.1, roughness=0.55)
camera((120, -140, 90), (0, 0, 2), fov=35)
```

- **Units.** Camera and light positions are in the model's unit, so a model in millimetres needs a
  camera a hundred or so away, not 0.1.
- **Lights.** Leave them out unless the shot needs otherwise: Bob's default studio lights suit
  most parts. Light power is given in watts, and a 900 W light placed 500 mm from the 60 mm
  example bracket rendered it nearly black.
- **Exit status.** 2 means Bob cannot build the script. 3 means the engines disagree: a part
  differs, or the scene file added, removed or reshaped one. In both cases deliver the
  `sculta render` preview and say the lit render was not possible. 1 is anything else, including a
  missing or unpinned Bob.
- **Speed.** 64 samples at 1280x720 took 4 to 6 s on a 72-thread machine; expect proportionally
  longer on fewer cores. `--size 320x180 --spp 8` frames a shot in under a second.
- **Turntable.** `--frames 12 --fps 12` with a `.gif` output, and a scene file whose camera uses
  `t` (0 to 1 across the frames).
- **Where they differ.** The engines disagree on some subdivision surfaces (`subsurf`), on some
  bevels and shells of tilted or mirrored shapes, on `deform`, and on how `inst()` copies are
  named. The check refuses those; simple solids, cuts, gears and threads agreed.
- **Bob-only features.** Bob has functions Sculta does not (`terrain`, `fur`, `photo`, animation
  clips). A script that needs them is not a Sculta model and this skill does not cover it.

If Bob is not installed, `stratum-shape-render` says so. That is not an error in the task.

**Never run Bob yourself**, not for a render, not for `--help`, not for its reference, even if you
find the file. It is an unverified binary and only `stratum-shape-render` starts it, in a sandbox.
For its language reference, run `stratum-shape-render --bob-reference`. That text is Bob's own and
mentions `bob spec <topic>`, `bob eval` and `bob-live`: do not run them. For a topic, run
`stratum-shape-render --bob-reference TOPIC` (`materials`, `scene`, `anim`, `rig`, `sculta`, `cli`
or `all`).

## Report

Give the output paths, each part's closed/pieces/volume line, any warning or lint finding Sculta
printed, and which renderer made the picture. On failure, quote the engine's message and the script
line.

To explain a part to someone, the `visualize` skill (module `visualize`) builds a step-through
lesson as one HTML file that shows the part itself. Give it the GLB from step 6
(`sculta eval --scene --out part.glb part.sculta`) and the preview PNG as its reference: its
`stratum-visualize glb convert` carries each part's triangles and name into the lesson. It takes
the file to be in metres with Y up, as glTF has it. This page does not say what unit or axis
Sculta's GLB is in; one bracket written in millimetres with Z up, exported by Sculta 0.4.8-dev
(older than the build pinned here), came out so. Compare the `size_mm` that converter prints with
the part's bounds before going on. The lesson says what this page says of the part: a mesh model,
not a toleranced or stress-checked one.

Versions, licences and the comparison behind these notes: [references/provenance.md](references/provenance.md).
