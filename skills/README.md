# Skill modules

Optional skills for a Stratum workspace, grouped into modules. Nothing here is installed by default. A node administrator chooses modules when building the skill store, and members then find the skills through `skills_search` or, for a pinned skill, in their coding assistant directly.

| Module | Skills | Needs |
|---|---|---|
| [github](github/README.md) | Pull request review, several repositories, projects, releases, Actions | `gh`, `git`, the member's `GH_TOKEN`, `api.github.com` |
| [engineering](engineering/README.md) | Documentation checks, skill authoring, structural code search, planning from requirements, Rust, Leptos web applications, WebAssembly, Jujutsu, complexity review | `git`; per skill: a Rust toolchain, `wasm-bindgen`, `cargo-leptos`, Node, `jj`, `stratum-skills`, the codebase-memory MCP server |
| [cad](cad/README.md) | Parametric CAD as Python models, drawings, structural analysis, PCB checks, robot descriptions, rendering | The offline toolchain in [`commands/cad`](../commands/cad/README.md), built into the workspace image |
| [diagrams](diagrams/README.md) | Mermaid diagrams for documentation; diagrams of a repository with checked citations; review of those diagrams against the source; interactive isometric figures of a mechanism | Node; `stratum-mermaid` and `stratum-diagram-index` from [`commands/diagrams`](../commands/diagrams/README.md); `stratum-sealmap-review` from [`commands/sealmap-review`](../commands/sealmap-review/README.md); for the figures' rendered checks a Chrome or Chromium |
| [documents](documents/README.md) | Reports, LaTeX articles and slides, books, Wardley maps | `stratum-reports` from [`commands/reports`](../commands/reports/README.md); a TeX distribution and Poppler for typesetting |
| [evidence](evidence/README.md) | Manuscript checks, citation audit, UK legal review, EU AI Act research, PDF signing | `stratum-papers`, Node, `pandoc`, Poppler; Python with pyHanko; named public hosts for online lookups |
| [ontology](ontology/README.md) | Authoring, enriching and querying an ontology kept as Obsidian Markdown, with guarded edits and cited answers | `ontomark` (a separate published program), `git`; optionally `stratum-ontology` from [`commands/ontology`](../commands/ontology/README.md) |
| [printing](printing/README.md) | Choosing presets, slicing offline for FDM printing and reviewing the result; stops before a printer | `stratum-slice` from [`commands/slicer`](../commands/slicer/README.md); OrcaSlicer 2.5.4 with its profiles |
| [electronics](electronics/README.md) | Circuit simulation from a SPICE netlist, checked against stated bounds, with the simulator confined | `stratum-spice` and the ngspice it stages, from [`commands/electronics`](../commands/electronics/README.md) |
| [shapes](shapes/README.md) | Quick watertight 3D parts from a short script, with an optional sandboxed lit render | `sculta`; for the render `stratum-shape-render` and `bob`, all from [`commands/shapes`](../commands/shapes/README.md) |
| [energy](energy/README.md) | Screening a UK ground-mounted solar site: spacing, capacity and yield offline, with optional PVGIS yield, forecast and feeder check | `solar-optimize` and `pvgis-fetch` from [`commands/solar`](../commands/solar/README.md); per option: two named public hosts, a Python environment |
| [aec](aec/README.md) | Architecture and interiors guides: site and zoning due diligence, workplace sizing, product research, schedules, specifications, presentations | Nothing for the guides; `stratum-aec` from [`commands/aec`](../commands/aec/README.md) for the estimate and the schedule check |
| [statistics](statistics/README.md) | SPSS-syntax statistics on local data files, results as JSON | `statcraft-run` from [`commands/statcraft`](../commands/statcraft/README.md), built from a pinned upstream archive |
| [seo](seo/README.md) | Search and answer-engine reviews from local evidence: a Search Console snapshot report, a watch over a static build, keyword, content, metadata and structured data guides, and a review of one page's answers | `stratum-toprank` and `stratum-page-evidence` from [`commands/toprank`](../commands/toprank/README.md) |
| [design](design/README.md) | Interface design references looked up offline: styles, colour palettes, font pairings, UX guidelines, chart types, landing patterns and notes for 23 technology stacks, and a starting design system generated from them. An audit method for an existing interface: source checks, measured contrast, WCAG 2.2 criteria cited by number, and a report of what was not checked. A guide to reviewing type: characters by Unicode, the CSS that controls type, and which rules are convention. A guide to the design of work between a person and an AI assistant over time, with each decision tied to a cited source | `stratum-uiux` from [`commands/uiux`](../commands/uiux/README.md), which carries the pinned data. Nothing required for the audit beyond `grep`: its contrast pass uses `stratum-uiux contrast` where that command is installed and `awk` where it is not; a browser the member can drive for its rendered checks. Nothing for the two guides beyond `grep`, `awk` and `find` for the type checks |
| [webdev](webdev/README.md) | A guide to running a third-party decoy and canary server on a website the operator owns, from a pinned commit; detects automated scanning. Native CSS, HTML and browser API alternatives looked up offline in a pinned snapshot of 208 guides, and a scan of chosen files for legacy patterns. A guide to daisyUI 5 component classes and themes in a Tailwind CSS 4 project | For the decoy guide nothing from this repository: on the operator's web host `git`, Node 24, a TLS reverse proxy and `github.com` to fetch the program. For the guidance, Node 22.13 or newer and `stratum-web-guidance` from [`commands/web-guidance`](../commands/web-guidance/README.md), with the pinned npm package it installs. For the daisyUI guide, the project's own daisyUI 5 and Tailwind CSS 4 |
| [visualize](visualize/README.md) | Step-through visual lessons as single offline HTML files: a 3D cutaway or a 2D diagram with controls, captions and an evidence panel; silent | Node 24 or newer; `stratum-visualize` from [`commands/visualize`](../commands/visualize/README.md) with the Visualize tool it stages from a pinned upstream archive; optionally a Chromium for the picture checks |
| [scheduling](scheduling/README.md) | Putting a member application on a calendar or interval, checking and pausing it, and reviewing the timing of jobs moved from an earlier scheduler | The signed `stratum` member client; `stratum-schedule-review` from [`commands/schedule-review`](../commands/schedule-review/README.md) |
| [workspace-tools](workspace-tools/README.md) | Image processing, page summaries, Gemini URL questions, read-only Reddit, and a transcript archive | One optional executable each from [`commands/workspace-tools`](../commands/workspace-tools/README.md); per skill: ImageMagick 7, a gateway model, the member's Gemini key, an approved Reddit application, `yt-dlp` and named hosts |
| [media](media/README.md) | FFmpeg essentials, checks and frame-exact assembly for a local video edit, a narrated walkthrough of a repository, Manim animations, Gaussian splats, checks of recorded physics motion | `ffmpeg`, `ffprobe`, `python3`; per skill: `manim`, `splat-transform`, `tesseract`, `stratum-video` from [`commands/video`](../commands/video/README.md) |
| [models](models/README.md) | Recording what a GGUF or safetensors model file is, checking a copy before it is served, naming what differs between two files, and an unsigned ledger of approved revisions; runs no model | `selvedge` 0.1.1, a separately published program installed with `cargo install --locked selvedge@0.1.1`; nothing from this repository |

## Build a store with modules

```sh
stratum-skills build --strict \
  --module skills/github --module skills/engineering \
  --out "$NEW_STORE"
```

Use a new output directory outside the checkout. Add `--source` and `--catalogue` to combine modules with a catalogue of your own, and `--overlay` for a project's replacements, which win over a module's skill of the same name. The [builder page](../docs/crates/stratum-skills.md#skill-modules) has the rules.

Read `egress-allowlist.txt` in the new store before mounting it: it lists the public hosts the chosen skills need. Then mount the store read-only in a test workspace and run `stratum-skills check` there. A skill in the store is not a tool on the `PATH`: the report says which commands, servers and credentials are missing. A skill teaches a procedure and grants nothing.

## What is published, and what is not

[The decision](../docs/design/skill-modules.md) has the five tests a skill passes before it is published here and the register of every skill that was considered. The checks that run on these directories are cases SM9 to SM12 of [the contract](../docs/expectations/skill-modules.md).

## Licence

Skill text written for Stratum is published under the repository's licence, `AGPL-3.0-only`. A skill that adapts other work keeps that work's licence in its own directory; each module's README names them.
