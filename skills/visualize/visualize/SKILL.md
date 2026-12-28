---
name: visualize
description: "Build a step-through visual lesson as one offline HTML file: a Three.js 3D cutaway or a 2D diagram with live controls, captions, a challenge and an evidence panel, using the pinned Visualize 5.0.0 tool. Use when someone wants a mechanism or a process explained by a picture they can step through, asks what happens if an input changes, or wants a guided walkthrough of a part made with the CAD or shapes skills, whose GLB export a lesson can show as it is. Lessons are silent: narration is not published here. Not for a single diagram, a chart of data, or an image."
---

# Visual lessons

`stratum-visualize` starts the scripts of [Visualize](https://github.com/Aaryan1524/Visualize) 5.0.0, staged read-only in the workspace image. You write the lesson: a specification file with its model, steps, claims and sources, and for a custom 3D picture a scene file. The tool validates them, assembles one HTML page and checks it. No model call happens inside the tool.

Run this first, and stop if `staged:` or `node:` answers `no`:

```sh
stratum-visualize info
```

It also says whether a browser was found. Read that line before promising a checked lesson.

## What a lesson is here

- **One HTML file**, about 1 MB, written to the path you give `--out`. It holds its own script, styles and fonts, and its content security policy lets it load and fetch nothing, so it opens from disk with no network. Links to sources in the evidence panel are ordinary links the reader may choose to follow. The policy does not stop a script from sending the reader's browser to another address, which is one reason to read a scene file that someone else wrote.
- **Silent.** Captions carry the words. Narration is not published here, and `stratum-visualize studio-voice` is refused.
- **Yours to check.** A build marks the page `Preview` or `Review pending`. Nothing here is a human review, and you never claim one.

| In the workspace | What you can deliver |
|---|---|
| A browser (`browser:` shows a path) | The whole procedure below, pictures looked at and the page's own checks run |
| No browser, a lesson with a built-in view | A finished build (`--strict-visual`) that passed the static check and that nobody has seen rendered. Say so |
| No browser, a lesson whose scene you wrote | A `--preview` draft only: `--strict-visual` will not build it before someone has looked at the picture and recorded that |

## Make a lesson

Keep each lesson in a folder of its own in the member's project, for example `lessons/<slug>/`. Every build goes to a path that does not exist yet. Write output paths without `..` and outside the staged tree: the command refuses the others, and it refuses the evidence commands that write (`--ready`, `--recheck`, `--picture`) on a specification inside the tree, so copy an example out before working on it.

1. **Ask what to show.** `stratum-visualize inspect-lesson --topic "<the question>"` suggests a renderer: `A` for a thing with a body, drawn in 3D; `C` for a process or structure, drawn as a diagram. On `clarify`, follow its reason and choose yourself. On `skip`, the request is not for a lesson.
2. **Find credible sources before drawing.** A standard, a paper, a textbook, a manufacturer's specification, official documentation. Save each as `<folder>/.sources/<slug>/<id>.txt`. Take numbers and wording from the passages. A lesson whose every result follows from its own arithmetic may say so in `selfContained` and cite nothing.
3. **Begin with an example that is drawn the way yours must be.**
   - For a custom 3D picture: `stratum-visualize new-lesson <slug> --topic "<the question>" --from <example> --dir <folder>`. Run `stratum-visualize new-lesson` alone for the ten examples, and choose by what must be drawn, not by subject. It writes `<slug>.spec.json` and `<slug>.scene.mjs`. Change what it is about and leave how it is organised. `--strict-visual` stops while any of the example's own sentences is still in the specification.
   - For a built-in view (meshing gears, a flow, an orbit, a curve, weights, a feedback loop, a topology) write `<slug>.spec.json` alone, after one of the six small examples under `examples/specs/` in the staged tree (`info` prints where that is): `gear-pair`, `compound-growth`, `orbital-escape`, `pid-control`, `queue-latency`, `transformer-attention`.
4. **Draft.**

   ```sh
   stratum-visualize spec validate <folder>/<slug>.spec.json
   stratum-visualize spec plan <folder>/<slug>.spec.json
   stratum-visualize spec build <folder>/<slug>.spec.json --preview --out <folder>/draft-1.html
   ```

   One model, in the specification, is where the picture, each displayed value, the challenge and its answers get their numbers. Use five to seven steps for a full lesson. Under `numbers`, say for each figure where it is from: a passage of a source, a calculation, or `"chosen"` when you picked it.

   The tool's own output names scripts this command refuses or names differently: after a build it suggests `studio-voice.mjs`, and `new-lesson` prints `node …/scripts/spec.mjs` lines and points at the upstream `SKILL.md`. Ignore the first, run the others as `stratum-visualize spec …`, and follow this page for the order of work.
5. **Check the evidence.** `stratum-visualize evidence-sources --hash <source.txt>` pins a source; `--ready <spec> --sources <folder>/.sources/<slug>` finds every quotation; `--outline <page>` lists the lines of a built page; `--recheck <spec>` records the lines you have read against their passages. Record only the lines you have yourself compared with their passage.
6. **Look at it** (browser). `stratum-visualize critique look <page> --out <folder>/critique`, view each picture it writes, complete `notes.json`, and run `stratum-visualize critique judge <folder>/critique`. Fix the weakest point and repeat, three rounds at most. Then `stratum-visualize evidence-sources --picture <spec>` and add your observation to it: `--saw "<observation>" --look <folder>/critique`.
7. **Finish and check.**

   ```sh
   stratum-visualize spec build <folder>/<slug>.spec.json --strict-visual --out <folder>/lesson.html
   stratum-visualize export-check <folder>/lesson.html
   stratum-visualize check-studio <folder>/lesson.html --evidence --shots <folder>/shots
   ```

   `export-check` is static and needs no browser. Leave `--evidence` off `check-studio` for a lesson that cites no source: with it the check stops at "expected evidence version 1 or 2". `check-studio` runs the page in a headless browser with software rendering.
8. **Have it reviewed by someone else.** `stratum-visualize spec review <spec> <lesson.html>` checks that the page is exactly what the specification builds and prints a review sheet for it to standard output; redirect it to a file in the lesson's folder. Someone other than the lesson's author then checks each claim against its source and each picture against the words. `stratum-visualize studio-review brief` and `verify` prepare and check that record; they need the pictures from step 7.

The tool's own manuals are in the staged tree: `stratum-visualize manual` lists them and `stratum-visualize manual references/evidence` prints one. Read `references/studio-engines` before writing a scene and `references/evidence` before citing. They are the upstream project's text: where they say `node <skill>/scripts/NAME.mjs`, run `stratum-visualize NAME`, and where they describe setup, narration, usage receipts, a live server, an MCP server or publishing to the project's gallery, that part does not apply here.

A scene file and a specification's model are code. `spec build` bundles the scene into the page, where the reader's browser executes it, and the tool's scripts run with the member's permissions. Read a scene from anyone else before building it.

## A lesson about an object another skill made

Visualize draws its scenes from code. It loads no mesh or CAD file itself, and its bundler takes only the scene's own JavaScript files. `stratum-visualize glb` supplies the missing step for one format: it reads a self-contained binary glTF file (`.glb`) and writes the part's triangles as a JavaScript module that the scene imports. The page then shows the part's own geometry, and still loads nothing when it is opened. STL, 3MF, OBJ and STEP are not read: export a GLB.

**Get the GLB** from the skill that made the part, with the command that skill's own page gives:

| The object | Its GLB | Take the dimensions from | Take the reference picture from |
|---|---|---|---|
| A CAD part or assembly (module `cad`) | `cad model export "$ID" GLB/<name>.glb`, without `--tolerance` or `--angle`: the default mesh is the coarsest one | The Python model, and `cad model inspect "$ID"` for the kernel's facts | `cad model snapshot "$ID" tmp/review.png` |
| A Sculta model (module `shapes`) | `sculta eval --scene --out <name>.glb part.sculta` | The script, and each part's bounds and volume as `sculta eval --json --critique part.sculta` reports them | `sculta render --scene --view quad --out preview.png part.sculta`, or the lit picture from `stratum-shape-render part.sculta shot.png` |
| A Blender render (skill `cad-render`) | The model's own export, as in the first row. The `scene.glb` a render was made from is meshed finely for a close camera and is many times the triangles | The CAD model behind it, never the render | The rendered PNG |
| A part prepared for printing (module `printing`) | The export of the model the mesh came from. That skill starts from an STL or 3MF and writes no GLB; the `cad` skill's exports reference says `cad stl export` converts an STL to one | The model the mesh came from; layer height and the like from the job's `settings.json` | The model's own snapshot |

**Read what the file holds, then convert it.** Put the GLB in the lesson's folder and run:

```sh
stratum-visualize glb inspect <folder>/<name>.glb
stratum-visualize glb convert <folder>/<name>.glb --out <folder>/<name>.part.mjs
```

Both print one JSON report; `convert` also writes the module, to a path that does not exist yet and ends in `.mjs`. Neither needs the staged tree or Node. Read the report before going on:

- `size_mm` is the part's size as the file states it. Compare it with the size you know from the source. glTF is in metres with Y up, and the file is taken at its word. A part a thousand times too large was written in millimetres: add `--file-unit mm`. A part lying on its side was written with Z up: add `--file-up z`. The CAD exporter's reference says it writes metres and Y up. The `sculta` skill does not say; its example bracket, exported by a Sculta older than the pinned one, came out in metres with Y up. So neither option should be needed for them, and `size_mm` is how you find out. The module is always in metres with Y up.
- `meshes` lists one entry for each placed part, with the `id` the scene will find it by, its triangles and its material. The id is the node's name in the file, or `node-N` for a node with none; a node whose mesh has several primitives gives `name.0`, `name.1`; a second use of an id adds `-n` and the node's number.
- `renamed` lists every name that is not in the module as the file has it. Only letters, digits, spaces and `-`, `_`, `.`, `/` are kept, anything else becomes `_`, and a name is cut at 96 characters. Use the id from `meshes`, not the name you remember.
- `dropped` lists what the file holds that the lesson will not show, and any material factor that was out of range and brought into it.
- `within_picture_record` says whether the module is at most 2 MiB (2,097,152 bytes), about 45,000 triangles for a part like the example. Above that, Visualize leaves the file out of its record of who looked at the picture, so `convert` refuses unless `--large` is added, and with `--large` you say so in the report.

| Carried into the lesson | Not carried |
|---|---|
| Triangles, and their normals where the file has them | Textures, texture coordinates, vertex colours, tangents |
| Each node's placement, applied to the vertices: an assembly arrives assembled | Animations and configuration sequences: the parts stand as the nodes place them, and nothing moves unless your scene moves it |
| Node names, as mesh ids | Cameras, lights, morph targets, lines and points |
| Each material's base colour, metalness, roughness, opacity and double-sidedness | Emission, a `MASK` material's cut-out, and every material extension (transmission, clear coat, index of refraction and the rest): glass arrives opaque |

Refused, with the reason, and nothing written: a `.gltf` with files beside it; a buffer or an image outside the file; Draco or meshopt compression and quantised vertex data; a sparse accessor; a skinned mesh; a file that points outside its own data or holds a coordinate or a material factor that is not a number; a file with no plain triangles (strips and fans are not read: export triangles); a file over 64 MiB, over 1,000,000 triangles or over 2,000 placed meshes, or with more than 20,000 nodes, 20,000 primitives, 2,000 materials or 16 MiB of JSON. Nothing here makes a mesh coarser. If the module is too large, export a coarser mesh from the skill that made the part: fewer segments in a Sculta script. A CAD export at the default mesh is already the coarsest that skill writes, so convert it with `--large`, or make the lesson about a smaller model.

**Use it in the scene.** Scaffold the lesson as in step 3 and keep the scaffold's `mount`, its import of the engine and the object it returns. Replace what it draws:

```js
import part, { build } from "./<name>.part.mjs";

const model = build({ size: 4 });   // a THREE.Group: longest side 4 scene units, centred on the origin
stage.registerPart("bracket", model, { anchor: [0, 0.3, 0], accent: "cobalt" });
```

- `build()` alone gives the part in metres, where the file put it. A stage is about 8 units across, so a part of a few centimetres needs `size`. `model.userData.scale` is then the number of scene units to a metre, for placing anything else beside the part. `part.bounds` holds the part's corners in metres.
- Each mesh is a child named by its id: `model.getObjectByName("<id>")`, with the id exactly as `meshes` printed it. Register either the whole group as one entity or each named mesh as its own, not both. An entity id in the specification is letters, digits, `_` and `-`; a CAD node name such as `arm/head/pin_1` is not one, so the scene is where the entity is tied to the mesh.
- The file's colours are used. `build({ size: 4, material })` gives every mesh one material of yours instead, such as the engine's `createClayMaterial()`.

Then build as in step 4: `stratum-visualize spec build <folder>/<slug>.spec.json --preview --out <folder>/draft-1.html`. A scene you edited is a hand-written scene, so the table at the top of this page applies: with no browser, the preview is all you can deliver, and nobody has seen it rendered.

**What the lesson may say.** The picture is the exported mesh, not a redrawing, and it is no more than the mesh: curves are facets at the export's tolerance, and a material extension the file used is not shown. Say that in the picture note. Dimensions still come from the model or the script, listed under `numbers` with where each came from; `size_mm` is a check on them, not a measurement. A lesson does not make a part more than its skill says it is: one about a Sculta part says it is a mesh model, neither toleranced nor stress-checked. When no GLB can be had, redraw the part in the scene from its dimensions, compare with the reference picture, and say it was redrawn by hand.

Keep the GLB in the lesson's folder beside the module. The module records the GLB's name, length and SHA-256 under `part.source`, and each mesh's node number in the file.

## For the headset object room

Stratum's object record (decisions D37 and D38, `docs/design/object-room.md` and `docs/design/physical-objects.md` in the Stratum repository) is a design that is not built: there is no publisher, no pod layout in code and no room. A lesson is proposed there as a further kind of representation. Until that is decided and built, do only this, which costs nothing and loses nothing:

- keep the specification, the scene file and the finished page together in the lesson's folder. The specification already is the guide as data: each step's `tab`, `title`, `narration`, `focus`, `callouts` and camera, and each entity's `id` and `label`;
- run `stratum-visualize files <folder>` and put its output in the hand-over. It lists each file with the four facts the record asks of a representation: path, media type, size and SHA-256.

When the lesson shows a converted part, the GLB in its folder is the file a `display` representation of the object would be, and `files` lists it as `model/gltf-binary`. The module names that file's SHA-256 and the node each mesh came from; the tie between a lesson's entity and a mesh is in the scene's code, not in data a room could read.

Do not write to a pod, do not invent a manifest, and do not tell the member a headset can show the lesson. The tool cannot export its scene as GLB.

## Not offered

`setup`, `studio-voice`, `voice`, `check-voice`, `publish`, `check-commons`, `build-site`, `live`, `check-live`, `mcp-server` and `studio-usage` are refused with the reason. The remaining upstream scripts (the pull-request map, the plain Studio scaffold, the older drawing tools) are not started either.

## Report

Give the lesson's path, size and SHA-256; which build it is (`Preview` or `Review pending`); whether a browser was present and which of steps 6 to 8 ran; the sources and every claim left unsourced; what the picture simplifies; and that the lesson is silent. For a lesson that shows a converted part, add the GLB's name and SHA-256, which skill exported it, its triangle count, what `dropped` and `renamed` listed, and whether `--large` was used. When the file leaves the workspace, send the output of `stratum-visualize notices` with it: the page embeds Three.js, the tool's player and fonts, and carries none of their licence notices itself.
