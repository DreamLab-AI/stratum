# Skill modules: which skills this repository publishes

[Decision register](ADR.md) · [Published modules](../../skills/README.md) · [Builder](../crates/stratum-skills.md#skill-modules) · [Contract](../expectations/skill-modules.md)

## D29 · Publish standalone skills here as optional modules

**Asked for by the operator on 19 December 2026 and built the same day. Unreleased, and not yet mounted in a workspace on a host.** Extends D09 (the skill store), D20 (a capability is installed independently) and D13 (each Agentbox capability gets a recorded answer). No earlier written proposal was found in the Stratum or Agentbox decision packs; this page is the record.

**Status re-verified 20 December 2026.** Released in `0.1.0-alpha.30` (`skills/` and `stratum-skills build --module` are in the tag); still not mounted in a workspace on a host.

A Stratum node ships no skills of its own. The [migration catalogue](../../deploy/skills/catalogue.toml) names 132 Agentbox skills and carries 15 of them from an Agentbox source archive; the other names are slots that only a project's reviewed replacement may fill. One project has written 117 such replacements natively for Stratum. Some of them need nothing that project owns: a checkout and `git`, a GitHub token, Node. A node run by anyone else cannot have them, because the text sits in a private repository.

**Decision.** This repository publishes skills in **modules** under [`skills/`](../../skills/README.md). A module is a directory with a `catalogue.toml` and one complete directory per skill. No module is installed by default: the node administrator names the modules to include when building a store, and that choice is the review. A skill is published only when it passes all five tests below; every other skill keeps a recorded disposition in the register, so nothing is dropped silently.

| Test | A skill passes when |
|---|---|
| Standalone | Its declared requirements are commands anyone can install. It needs no member application, no sidecar and no hub route, and no command of this project that this repository does not build. |
| Provenance | Its text was written for Stratum, or it carries the upstream licence and notice in its own directory and that licence allows redistribution here. |
| Clean | It names no private host, address, account, key or person, and no link leaves its module. |
| General | It is useful on a node that is not the author's. It does not describe one operator's providers or estate. |
| Whole | It is published as a complete directory with its full requirements. No half of a skill is published without the tool it drives. |

**How a module is used.** `stratum-skills build` takes `--module DIR`, repeated for several. Modules alone make a store; with a base catalogue a module adds names the catalogue does not mention, fills its `overlay` slots and replaces skills it carries. A module cannot bring back a skill the catalogue merges or drops, two modules cannot offer one name, and a project's `--overlay` replaces a module's skill. A skill in a module that cannot be read fails the build, with or without `--strict`. The [crate page](../crates/stratum-skills.md#skill-modules) has the commands and the [contract](../expectations/skill-modules.md) the cases.

**Licence.** The repository is `AGPL-3.0-only` and first-party skill text is published under it. A directory that adapts someone else's work keeps that work's licence file beside the text; the module's README lists which.

*Alternatives considered.* A separate skills repository would need its own releases, checks and licence review for text that changes with the builder's catalogue schema; it is the right home once another project contributes modules. Making the published skills part of the default workhorse store would install text and egress hosts nobody on that node chose. Publishing every standalone-looking skill at once would have put reference material of unrecorded origin, and text that directs a reader to software they cannot obtain, into a public repository that cannot take it back.

**Reading before publication.** Nineteen skills passed a first screen of declared requirements, licence files and private markers. An independent full reading of all 91 files then held seven of them back: a skill whose commands and prose tracked an unlicensed public repository, a licence notice that its source repository's own licence contradicted, a template whose manifest named a licence its module did not, and four skills whose text depended on unpublished skills or operator services. Twelve were published first. The seven followed after three more readings: the FFmpeg skill was written again from nothing and published without the seven recipes that still followed that repository's order and examples, the two references with the disputed licence were removed, the template was given its licence file, the dependent text was made to stand alone, and errors of law and drafting that the readings found in the legal references were corrected. Two more (`manim`, `supersplat`) followed on 24 December after the same adaptation and reading. That reading held two others back: `leptos`, whose scaffold did not compile and whose library recommendations had gone stale, and `fossflow`, moved to the provenance row for a format description of unrecorded origin and an example drawn from a real private network. The mechanical checks in the contract would have passed all nineteen as they first stood, which is why the reading, not the test, is the gate.

*Cost.* A published skill now has two copies until the project that wrote it builds from the module instead of its own directory; the module is the canonical text from the day it is published, and the project's copy should become an overlay only where it differs on purpose. Each module adds review work to this repository: text, scripts and licences are read before every change, and `cargo test -p stratum-skills` checks the mechanical part (cases SM9 to SM12).

*Review trigger.* A second project offering modules, a module over 5 MiB, the first skill that needs a published workspace command, or a request to install a module by default.

## The register

The triage of 19 December 2026 covers the 117 project replacements. Every name is already in the public migration catalogue. A skill moves up the table when the thing in its row is resolved, and is published in the same change that resolves it.

| Disposition | Count | Skills |
|---|---|---|
| **Published** in a module | 60 | [aec](../../skills/aec/README.md): `architecture-studio`; [cad](../../skills/cad/README.md): `cad`, `cad-drawing`, `cad-fea`, `cad-pcb`, `cad-render`, `cad-robot`; [diagrams](../../skills/diagrams/README.md): `diagrams-as-code`, `mermaid-diagrams`, `sealmap-review`; [documents](../../skills/documents/README.md): `book-publishing`, `latex-documents`, `report-builder`, `wardley-maps`; [energy](../../skills/energy/README.md): `uk-solar-planner`; [engineering](../../skills/engineering/README.md): `agentic-jujutsu`, `autoresearch`, `bhil-methodology`, `codebase-memory`, `codex-companion`, `docs-alignment`, `expel-lesson-extractor`, `lazy-fetch`, `prd2build`, `provenance-tracking`, `rust-development`, `security-testing`, `skill-builder`, `skill-tuning`, `stream-chain`, `token-audit`, `tree-search-coder`, `vanity-engineering-review`, `voyager-skill-library`, `wasm-js`; [evidence](../../skills/evidence/README.md): `citation-audit`, `eu-ai-act`, `paper-orchestra`, `pdf-signing`, `uk-legal`; [github](../../skills/github/README.md): `github-code-review`, `github-multi-repo`, `github-project-management`, `github-release-management`, `github-workflow-automation`; [media](../../skills/media/README.md): `ffmpeg-processing`, `isaac-sim`, `manim`, `supersplat`, `terracraft`; [ontology](../../skills/ontology/README.md): `ontology-augment`, `ontology-core`, `ontology-enrich`; [printing](../../skills/printing/README.md): `cad-print`; [scheduling](../../skills/scheduling/README.md): `hermes-scheduler`; [workspace-tools](../../skills/workspace-tools/README.md): `gemini-url-context`, `imagemagick`, `reddit`, `web-summary`, `youtube-transcript-archiver` |
| **Adapt, then publish.** The text directs the reader to a member application, an operator service or a skill that is not published, or its reading found technical errors still to correct | 7 | `anatomy`, `art`, `diagram-design`, `explainer`, `game-dev`, `leptos`, `visioncraft` |
| **Confirm provenance.** The directory carries material whose origin or licence is not recorded beside it | 9 | `bencium-controlled-ux-designer`, `bencium-creative`, `daisyui`, `design-audit`, `fossflow`, `open-design`, `relationship-design`, `sparc-methodology`, `typography` |
| **Publish with its tool.** Needs a workspace command that is not yet in this repository ([D36](addons.md)) | 18 | `bencium-aeo`, `codeact`, `codebase-video`, `cost-estimation`, `cuda`, `jupyter-notebooks`, `modern-web-guidance`, `podcast-knowledge-ingest`, `prose-sanitiser`, `pytorch-ml`, `ruvector-catalog`, `selvedge`, `statcraft`, `toprank`, `ui-ux-pro-max-skill`, `unsloth`, `video-production`, `weight-space-programming` |
| **Stays with the application.** Needs a member application or a hub route, and ships with that application | 19 | `blender`, `browser`, `ceramic-search`, `chrome-cdp`, `comfyui`, `context7`, `deep-research`, `deepseek-reasoning`, `email-search`, `host-webserver-debug`, `meta-xr-sdk`, `motion-designer`, `perplexity-research`, `qgis`, `ruvnet-brain`, `spark-scene`, `swarm-advanced`, `system-one`, `web-researcher` |
| **Stays with the project.** Describes one operator's own providers | 4 | `dream-machine`, `gcloud`, `payment-router`, `unreal-engine` |

Six Agentbox skills have no same-name replacement and are not candidates: four are retired with the old runtime and two are covered by another skill.

Two published skills are not from this register: [`sculta`](../../skills/shapes/README.md), in the module `shapes`, and [`circuit-sim`](../../skills/electronics/README.md), in the module `electronics`, were written here on 25 December 2026. With them the modules hold 62 skills, 60 of them from the register.

## What is not decided

- Whether the project that wrote these skills now builds its store from the modules. Until it does, a change made in one copy is not in the other.
- Where published workspace commands live is now settled by [D36](addons.md): in this repository, under `commands/`, outside the core build. The largest row of the register waits on that work, not on a decision: a skill and the tool it drives are published together or not at all.
- A further tranche. The skills in the *adapt* row need their references to unpublished applications, services and skills made conditional or removed, then the same five tests and a full reading. The *provenance* row needs each source's licence confirmed with its owner or the material written again.
- Who keeps the legal references current. `uk-legal` and `eu-ai-act` carry dated statements of law; the repository has no owner for them after the dates they carry.
