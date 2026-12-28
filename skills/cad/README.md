# Module: cad

Six skills over one offline CAD toolchain. A model is a Python file; everything else is derived from it.

| Skill | Use it to |
|---|---|
| `cad` | Create and edit parametric parts and assemblies as build123d Python models; export STEP, STL, 3MF, GLB and DXF; measure and check manufacturability |
| `cad-drawing` | Make a dimensioned engineering drawing of a part as a PDF |
| `cad-fea` | Check whether a part or bonded assembly holds under its loads (netgen mesh, CalculiX solve) |
| `cad-pcb` | Create, lay out and review native KiCad boards and schematics |
| `cad-render` | Render product images and turntables from a CAD model with Blender Cycles |
| `cad-robot` | Write and check robot and world descriptions (URDF, SRDF, MJCF) from a CAD model |

**Needs.** The `cad` and `stratum-cad` commands, which are one launcher over a pinned Python toolchain. They are published in this repository, in [`commands/cad`](../../commands/cad/README.md), and installing them means building a workspace image layer from about a hundred pinned wheels: it is the heaviest add-on here. Each skill starts with `cad stratum-info` and stops if the installed command is not that build. Slicing a model for a 3D printer is a separate skill and tool, not published yet. A step-through lesson about a model is the `visualize` skill, in the module of that name; it shows the part from a GLB that `cad model export` writes, converted by `stratum-visualize glb convert`, and reads no STEP. `cad` and `cad-render` each carry one paragraph that says so, added here on 28 December 2026 and not in text-to-cad. No GLB from this toolchain has been tried with it.

Every skill runs the member's own Python model code with the member's permissions. Use them on trusted projects in an isolated workspace.

**Adapted by reading; not run in this form.** The skills were adapted to this launcher (offline, no viewer for the person, no GPU, a fixed list of commands) and read in full four times against its source, the last time by a reader who had not seen them. The private toolchain they came from passed its offline integration test in December 2026, but the build route published here and these skills' wording have not been run. A few statements can only be settled by a run, for example whether `cad model export` writes `.3mf` and `.glb` under this launcher, and some example snippets come from upstream unchanged. Treat a command that fails as a fault in the text and report it.

**Licence.** These six skills adapt the skills of text-to-cad v0.11.8 and keep its MIT licence in each directory (`LICENSE`), with the copyright holder as that release names it, Thompson Labs LLC (later releases name Thompson Labs Inc.). `cad-pcb` also carries the licence of KiStack (American Embedded, LLC), from which parts of it are adapted: the MIT terms with one added condition, that the American Embedded logo may not be reproduced without permission. No logo is included. The toolchain's wheels have their own licences: review them before distributing a built image.
