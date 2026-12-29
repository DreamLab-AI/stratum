# Workspace commands

Small programs that a skill drives inside a workspace. They are first-party add-ons ([D36](../docs/design/addons.md)): none is part of the core build, each has its own manifest, lock file and version, and each is published together with the skill that explains it.

| Command directory | Provides | Skills that need it | Runs on |
|---|---|---|---|
| [ontology](ontology/README.md) | `stratum-ontology` | `ontology-augment` (module `ontology`), optionally | Rust, source only; `ontomark` 0.15.0 and `git` at run time |
| [solar](solar/README.md) | `solar-optimize`, `pvgis-fetch` | `uk-solar-planner` (module `energy`) | Rust, source only; `re.jrc.ec.europa.eu` for the optional PVGIS query |
| [schedule-review](schedule-review/README.md) | `stratum-schedule-review` | `scheduled-jobs` (module `scheduling`) | Rust, source only |
| [workspace-tools](workspace-tools/README.md) | `stratum-imagemagick`, `stratum-web-summary`, `stratum-gemini-url-context`, `stratum-reddit` (MCP servers), `stratum-transcripts` | `imagemagick`, `web-summary`, `gemini-url-context`, `reddit`, `youtube-transcript-archiver` (module `workspace-tools`) | Rust, source only; per tool: ImageMagick 7, the workspace egress and gateway sockets, `yt-dlp` and FFmpeg |
| [papers](papers/README.md) | `stratum-papers` | `paper-orchestra` (module `evidence`) | Rust on Linux, source only |
| [usage](usage/README.md) | `stratum-usage` | `token-audit` (module `engineering`) | Rust; a static Linux binary |
| [candidates](candidates/README.md) | `stratum-candidates` | `tree-search-coder`, `voyager-skill-library`, `expel-lesson-extractor` (module `engineering`) | Rust, source only; `python3` to score |
| [evidence](evidence/README.md) | `stratum-plan`, `stratum-experiment`, `stratum-provenance` | `bhil-methodology`, `autoresearch`, `provenance-tracking` (module `engineering`) | Rust, source only |
| [local-jobs](local-jobs/README.md) | `stratum-review`, `stratum-terrain` | `security-testing` (module `engineering`), `terracraft` (module `media`) | Rust; Linux only (seccomp) |
| [reports](reports/README.md) | `stratum-reports` | `report-builder`, `latex-documents`, `book-publishing`, `wardley-maps` (module `documents`) | Rust |
| [cad](cad/README.md) | `cad`, `stratum-cad` (one launcher), `stratum-cad-stage` (installer) | `cad`, `cad-drawing`, `cad-fea`, `cad-pcb`, `cad-render`, `cad-robot` (module `cad`) | Rust launcher over a pinned Python toolchain; x86-64 Linux image layer, source only |
| [slicer](slicer/README.md) | `stratum-slice`, and a script that stages OrcaSlicer 2.5.4 | `cad-print` (module `printing`) | Rust; Linux x86-64 with OrcaSlicer's libraries |
| [shapes](shapes/README.md) | `stratum-shape-render`, and a script that stages `sculta` and `bob` | `sculta` (module `shapes`) | Rust; Linux 6.12 or newer (Landlock, seccomp) |
| [electronics](electronics/README.md) | `stratum-spice`, and a script that builds ngspice 47 from source | `circuit-sim` (module `electronics`) | Rust; Linux 6.12 or newer (Landlock, seccomp) |
| [sandbox](sandbox/README.md) | No command: the library that `shapes` and `electronics` confine their engines with, and `video` FFmpeg and Tesseract | None directly | Rust; Linux 6.12 or newer |
| [chain](chain/README.md) | `stratum-chain` | `stream-chain`, `lazy-fetch` (module `engineering`) | Rust, source only; `git` for sessions |
| [tuning](tuning/README.md) | `stratum-tune` | `skill-tuning` (module `engineering`) | Rust on Linux, source only; `python3` for its tests |
| [diagrams](diagrams/README.md) | `stratum-mermaid`, `stratum-diagram-index` | `mermaid-diagrams`, `diagrams-as-code`, `sealmap-review` (module `diagrams`) | Node 18 or newer |
| [aec](aec/README.md) | `stratum-aec` | `architecture-studio` (module `aec`) | Rust, source only |
| [statcraft](statcraft/README.md) | `statcraft-run` | `statcraft` (module `statistics`) | Rust and Make, source only; fetches one pinned, checksummed archive of the StatCraft engine and its locked crates at build time; not built by CI |
| [visualize](visualize/README.md) | `stratum-visualize`, and a script that stages Visualize 5.0.0 | `visualize` (module `visualize`) | Rust launcher over a Node tool staged from one pinned, checksummed archive and its locked npm packages; Node 24 or newer in the image; CI tests the launcher, not the tool. The launcher itself reads a GLB into geometry for a lesson, with no tree and no Node |
| [toprank](toprank/README.md) | `stratum-toprank`, `stratum-page-evidence` | `toprank`, `answer-engine-review` (module `seo`) | Rust on Linux, source only |
| [companion](companion/README.md) | `stratum-companion` | `codex-companion` (module `engineering`) | Rust on Linux, source only; the `codex` CLI for the direct route |
| [sealmap-review](sealmap-review/README.md) | `stratum-sealmap-review` | `sealmap-review` (module `diagrams`) | Rust on Linux, source only; `stratum-diagram-index` for rotation over a directory |
| [video](video/README.md) | `stratum-video` (fifteen tools as its first argument) | `video-production`, `codebase-video` (module `media`) | Rust, source only; `ffmpeg` and `ffprobe` at run time for seven of the tools and `tesseract` for one, which start them only in the sandbox: Linux 6.12 or newer (Landlock, seccomp); two modules adapted from a pinned upstream commit under that project's MIT licence, five carried from a first-party package under Apache-2.0 |
| [uiux](uiux/README.md) | `stratum-uiux` | `ui-ux-reference`, and the contrast pass of `design-audit`, which does not require it (module `design`) | Rust, source only; embeds 35 data tables from a pinned upstream commit under that project's MIT licence, one of them with rows that follow two other publishers' guidelines, credited beside it; its `design-system` subcommand is a port of that project's generator; its `contrast` subcommand computes WCAG 2.2 contrast ratios of hex colour pairs given as arguments or on standard input; writes files only under a folder given with `--output-dir` |
| [generation-cache](generation-cache/README.md) | No workspace command: the source of the `generation-cache` crate (Apache-2.0), a library with a command-line entry that `video` wraps as `stratum-video generation-cache` | None directly | Rust; developed and tested on Linux. 0.2.0, here, is on crates.io, and `video` pins it; 0.1.0, also there, has two faults that 0.2.0 corrects |
| [web-guidance](web-guidance/README.md) | `stratum-web-guidance` | `modern-web-guidance` (module `webdev`) | Node 22.13 or newer and an `env` with `-S`, source only; a launcher over one npm package pinned by version and digest (Apache-2.0), which the image build installs beside it and which is not in this repository; started by its own name it runs under Node's permission model, writes no file and starts no program, and refuses to run otherwise; the network is not restricted by that model; CI tests the launcher against a stand-in package, not the package |

## Put a command in a workspace

For a released Rust family use `cargo install --locked --version "=X.Y.Z" PACKAGE` with the approved exact version and an empty install root. For source-only families build from this repository at a pinned revision, then stage the executable into the workspace image. For a Rust command:

```sh
cargo build --release --locked --manifest-path commands/usage/Cargo.toml
stratum-skills bundle --binary commands/usage/target/release/stratum-usage ...
```

[The builder page](../docs/crates/stratum-skills.md#optional-workspace-commands) has the rest of the `bundle` command. A skill in the store is not a command on the `PATH`: `stratum-skills check` in the workspace reports which commands are missing.

## Check a command

Rust packages must also pass from the extracted archive. CI compares the bundled usage fixtures with the skill examples. CI runs every command that has a manifest at the top of its directory this way in the `addons` job.

`candidates`, `chain`, `local-jobs` and `reports` are source-only for now (`publish = false`): their tests read their skills' examples and templates from `skills/`, so they are checked in this tree and are not yet packed as standalone archives. `slicer`, `shapes` and `electronics` are source-only too: each is useful only beside the engine its script stages. `sandbox` is a library that those two and `video` build from this tree. `ontology` is source-only too: it is useful only beside `ontomark`, which its query tests drive. `solar` is source-only for now. `schedule-review` is source-only: its tests embed the skill's example. `workspace-tools` is source-only for now. `sealmap-review` is source-only for now. `companion` is source-only for now. `aec` is source-only: it embeds two of its skill's data files. `statcraft` is source-only and has no manifest of its own at the top of its directory: its Makefile assembles a workspace from a pinned upstream archive and the runner crate. `toprank` is source-only: its tests read the skill's example snapshot. `uiux` is source-only for now: it carries its data in its own directory and reads nothing from `skills/`. `visualize` is source-only: it is useful only beside the tool its script stages, and the tests that drive that tool are ignored in CI. `video` is source-only: its tests read the skill's examples, and the 42 of them that need FFmpeg or the sandbox are ignored in CI. `web-guidance` is source-only: it is useful only beside the npm package its lock file pins, and the four tests that drive that package are skipped in CI, where nothing is installed. A deployment takes them at a full commit id.

`generation-cache` is a different case. It is a crate on crates.io under its own name, without the `stratum-` prefix, and `video` takes it from there by exact version, not from this tree. Its `generation-cache` program is the crate's own entry and is not a workspace command: nothing stages it, and a workspace reaches the same command line as `stratum-video generation-cache`. Versions 0.1.0 and 0.2.0 are published; 0.2.0, in this tree, corrects two faults in 0.1.0, and `video` pins `=0.2.0`. `video` still resolves the paths it passes on and refuses a cache that holds a symbolic link at any level, which is more than the crate asks. The `addons` job builds and tests it like the others, and it reads nothing from `skills/`.

A test that drives an external tool (a TeX distribution, a scanner) is marked ignored, so CI reports it as not run instead of failing or passing silently. Run those where the tools are installed with `cargo test --locked -- --include-ignored`; each command's README says which tools.

```sh
cargo test --locked --manifest-path commands/usage/Cargo.toml
(cd commands/diagrams && node --test)
```

## Licence

Verified first-party commands default to `AGPL-3.0-only`. Preserve existing licences and attribution. Hold uncertain sources and unlicensed third-party material. `commands/diagrams/vendor/pele` is the Pele Mermaid parser (MIT), vendored at the version and digest in its `VERSION` file. `commands/uiux/data` holds the UI/UX Pro Max data tables (MIT), unchanged, at the commit and digests in its `SOURCE` file, and the `design-system` subcommand of `commands/uiux` is a port of that project's generator at the same commit: three of its modules follow two of that project's scripts, as its `NOTICE` lists, under the licence kept as `data/LICENSE`. One of those tables, `react-performance.csv`, holds rows that the upstream project shortened from Vercel's React Best Practices (MIT, as its publisher states) and, for two rows, checked against the React documentation (CC BY 4.0); `data/react-performance.NOTICE` credits both, quotes the first publisher's licence statements and carries the MIT permission notice; that publisher ships no licence file and no copyright line, so none is reproduced. `commands/video` adapts three files of Kinoloom (MIT) in two of its modules, at the commit in its `NOTICE`, and carries that licence as `LICENSE-MIT`. `commands/generation-cache` is first-party work under Apache-2.0, the licence its crate was first published under, and carries that text as its `LICENSE`. `commands/web-guidance` carries nothing of the npm package it reads (`modern-web-guidance` 1.0.0, Apache-2.0): its `NOTICE` gives the package's address and digest and the two repositories it comes from, and the package's own licence and third-party notices are installed with it.
