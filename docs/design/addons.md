# D36 · First-party add-ons live in this repository

[Decision register](ADR.md) · [Extensions (D20, D21)](extensions.md) · [Skill modules (D29)](skill-modules.md) · [Skills crate page](../crates/stratum-skills.md)

**Accepted 24 December 2026.** Applies D20 and D21 to the features one project built against Stratum while the extension contract was taking shape, and settles the point D29 left open: where published workspace commands live.

## Context

Stratum separates a node's core from what a node may add. D20 says a fresh node works with an empty optional catalogue. D21 says "keep reusable SDK examples and first-party packages in Stratum" and that a separate extension repository holds an estate's "private integrations and host configuration".

The first half has not happened. Core is here. The add-ons were written in one consuming project's repository, so that work on them could continue while core was being cut out of the system that came before it. That repository now holds, by its own manifests:

| Kind | What it is | There | Here |
|---|---|---|---|
| Skills | Instructions an assistant can discover | 118 | 21, in four modules (D29) |
| Workspace commands | Small programs a skill drives, staged into a workspace image | 35 directories | none |
| Sidecar applications | Supervised per-installation tools behind the member surface (D20) | 16 | one, `stratum-rvf` |
| Scheduled jobs | Finite work on a calendar (D20) | 2 | the report job |
| Operator providers | Infrastructure behind a policy-enforcing broker | 16 | none |
| Engine images | Third-party engines packaged for a provider | 7 | none |

Two things follow. A node run by anyone else cannot have these features, although most of them are general: diagrams, CAD, reports, notebooks, browser automation, research. And D29 cannot finish: 57 skills in its register wait on a command that is not in this repository, and 19 on an application that is not.

Most of this material was public before, in the system Stratum replaces. That establishes prior publication. It does not establish provenance: the reading done for D29 found, in that same published material, text that followed an unlicensed source and references under a licence that forbids derivatives. Nine of the twenty-three skills read for D29 were held back.

## Decision

### 1. This repository is the home of first-party add-ons

Skills, workspace commands, sidecar applications, scheduled jobs and generic operator providers that are useful on a node other than their author's are published here. The consuming project keeps its deployment: which add-ons it selects, at which versions, with which bindings, credentials and host configuration, and the few features that are only its own (section 4).

### 2. Layout

```
crates/             core: what every node enforces
skills/<module>/    skill modules (D29)
commands/<name>/    workspace commands
sidecars/<name>/    sidecar applications (D21)
jobs/<name>/        scheduled jobs
providers/<name>/   generic operator providers
scripts/sidecars/   one build, test and release entry point (D21)
```

Group related binaries with the same dependencies and release cycle in one command family. Each Rust family owns an independent Cargo workspace and lock file. Use the `stratum-` prefix for package and command names.

Each add-on directory owns its source, locked inputs, build recipe, manifest, fixtures, licence and operator notes, as D21 requires of a package.

**Add-ons are outside the core build.** None is a member of the root Cargo workspace. `sidecars/stratum-rvf` is the model: its own workspace, lock file and supply-chain policy, and a CI job that names its manifest in every command. Core does not depend on an add-on, an add-on does not reach into core except through published crates, and removing every add-on directory leaves a node that builds, passes its tests and runs.

**Add-ons have their own versions.** A node release does not release an add-on, and an add-on release does not need a node release. An add-on states the oldest node contract it works with.

**Licence.** The repository is `AGPL-3.0-only`, and this default covers only verified first-party work we own. Preserve JSS attribution and all third-party notices. Hold unlicensed third-party material and uncertain sources pending evidence. An add-on already offered under MIT or Apache-2.0 keeps that licence and carries its text. Third-party material keeps its own notice in the add-on's directory, as D29 requires of a skill.

### 3. A deployment consumes add-ons by the published route

There is one route, and the project that wrote the add-ons uses it like anyone else:

| Add-on | How a deployment takes it |
|---|---|
| Skill module | `stratum-skills build --module`, with `--overlay` for the deployment's own text (D29; released) |
| Workspace command | Install released Rust families from crates.io by exact version with `--locked`. For source-only commands use a full commit ID. Stage with `stratum-skills bundle --binary` |
| Sidecar application or job | A release pinned by image digest with its manifest, approved for the node and installed by a member (D20; the delegated skill token and automatic state upgrades are still design targets) |
| Provider | Deployed by the operator from a pinned release, behind its broker |

A deployment records its repository revision and each independent release pin. It adds nothing to an add-on's source: what it needs differently it supplies as configuration, a binding or an overlay.

### 4. What stays with a deployment

An add-on stays out of this repository when it:

- describes one operator's own services, accounts or estate (in the D29 register: `dream-machine`, `payment-router`, `gcloud`, `unreal-engine`);
- exists to connect two things only that operator runs;
- carries credentials, host paths, schedules or member lists, which are configuration and never source here;
- fails the gate in section 5 and is not worth repairing for general use.

The author keeps such an add-on in its own repository in the same layout, and installs it by the same route.

### 5. The gate

Nothing is copied here on the strength of having been published before. Each add-on passes, before its first commit to this repository:

1. **A full independent reading** of every file, by someone who did not prepare it, for secrets, private hosts and names, estate-specific behaviour, and text or code that follows a source whose licence does not allow it. D29 records why a mechanical screen is not enough.
2. **Provenance.** Where it came from is written down beside it. "Adapted from" a named source means that source's licence was read.
3. **A build from a clean checkout** with an empty cache and no sibling repository (D21), and its own tests passing there.
4. **Whole.** An add-on is published with what it needs: a skill with its command, a command with the skill that explains it. D29's five tests still apply to the skill.
5. **A statement of what was not checked**, in the add-on's notes.

Before registry publication verify the name and owners, review dependency licences, retain corresponding source and notices, and test the packed archive and downstream install. Require independent review and green CI on the merged source. Verify the exact registry install before switching the deployment pin.

An add-on that fails is held with the reason recorded, as D29's register does for skills. A defect found in the reading is corrected here and the correction is offered back to the copy it came from.

### 6. Order of work

| Phase | Work | Changes a running node? |
|---|---|---|
| 0 | This record. | No |
| 1 | The commands that unlock the most skills for the least code: diagrams, security review, CAD, reports, usage audit, notebooks. With each, its skills. The add-on CI job arrives with the first one. | No |
| 2 | The remaining commands, by family. | No |
| 3 | Sidecar applications and the skills that ship with them. | No |
| 4 | Generic providers and engine images, one at a time. They hold upstream credentials and broker policy; each gets a security review as well as the gate. | No |
| 5 | The consuming project takes each family by the route in section 3 and deletes its own copy once the published one is in use. | Yes: its workspace image is rebuilt. Each switch needs a host run recorded under `docs/evidence/`. |
| 6 | The skills D29 still lists as needing adaptation or confirmed provenance. | No |

Phases 1, 2 and 6 can run in any order and in parallel. Phase 5 follows each family, not the whole of phases 1 to 4.

## Alternatives considered

- **A separate public repository for add-ons.** It keeps core's CI and releases untouched and suits mixed licences. D21 already allows it for another author. For first-party add-ons it would put a skill and the command it drives in two repositories, and a change to both in two reviews. Keeping add-ons outside the core workspace gives the same isolation without the split.
- **Each command as a crate on crates.io.** A publish cannot be withdrawn, it fits only the Rust commands, and it is some thirty names to keep current. It remains open, later, for a command that proves worth a name of its own.
- **Leave them where they are.** The register in D29 stays at about a fifth of the estate, and "a general node" means a node without most of what makes one useful.
- **Copy everything at once, since it was public before.** The D29 readings are the argument against: a public repository cannot take back what it published.

## Consequences

- This repository gains many small packages. CI for them must be scoped by path, or every documentation change pays for every add-on.
- Until phase 5 reaches a family, that family has two copies, and a fix made in one is not in the other. The published copy is canonical from the day it lands.
- Each tranche costs readings. The three D29 tranches took between one and four independent readings each.
- Phase 3 can publish sidecars before the D20 installation contract is complete, but "the published route" for them is not finished until it is.
- The `stratum-` prefix on a command now means what it says: first-party, in this repository.

## Acceptance

The operator approved the layout, prefix, deployment boundary and licence default. Each later phase is accepted add-on by add-on, by the gate in section 5, and phase 5 by host evidence.

For the structure itself, when the first add-on lands:

- the root workspace builds and passes its tests with the add-on directory removed;
- a change under `commands/`, `sidecars/`, `jobs/` or `providers/` runs the add-on job and a change elsewhere does not;
- the add-on builds from a clean checkout with no network beyond its locked inputs.

## Rollback

Before phase 5, removing an add-on directory removes the add-on; no node depends on it. After a deployment has switched a family, rollback is that deployment pinning the previous revision, which is why the private copy is deleted only after the published one has run.

## Review trigger

A second publisher offering add-ons here; add-on CI passing ten minutes on an unrelated change; an add-on that needs a privilege core does not offer (D20 says to specify the contract first); or a tranche in which the gate holds back more than half of what was read.

## Progress and practice at 26 December 2026

**Where the work stands.** Phases 1 and 2 are under way. One command, `stratum-usage` 0.2.0, is on crates.io. No node release contains anything published under D36, nothing has been deployed or run on a host, and no deployment has switched a family (phase 5).

| Kind | Here now |
|---|---|
| Skills | 64, in seventeen modules; 62 of the 117 in D29's register, with 16 in its "publish with its tool" row, 15 of them still waiting for a tool. On 28 December 2026 the sixteenth, `answer-engine-review`, was published: 65 skills, 63 from the register, 15 in that row |
| Workspace commands | 23 families under `commands/`, listed in [its README](../../commands/README.md); `stratum-usage` is on crates.io and the others are source only |
| Sidecar applications | one, `stratum-rvf` |
| Jobs, providers, engine images | as before |

The CI `addons` job builds and tests every family that has a manifest at the top of its directory. One family, `statcraft`, has none and is checked by hand. `visualize` has a manifest for its launcher, which the job tests; the tool that launcher starts is staged from a pinned archive, which the job does not fetch, and is checked by hand.

**Practice settled since 24 December.** These eight points are how the gate in section 5 has been applied since 24 December; the text of section 5 is unchanged. Points 1 to 4, and the collector in point 5, answer blockers that independent readers raised. The removed subcommand in point 5 and the move to Rust in point 6 were the author's choices while preparing a tranche, point 7 repaired an overlay build that failed, and point 8 is how the author handled notes that did not block.

1. **Pin the source and diff every file.** An add-on adapted from someone else's work names the upstream repository and the exact commit, keeps the licence file unchanged beside the text, and lists each passage that differs, in a `NOTICE` (`toprank`) or the module README. The diff against the pinned commit is made before the first reading, together with whatever the upstream project itself has since removed or corrected. Where upstream has corrected its text, the pin moves to the corrected commit.
2. **The upstream's product name is disclosed or dropped.** A skill that keeps a source's product title says so and why (`architecture-studio`). A skill that kept only an idea from its source takes a plain name, and the old name is recorded where an overlay would meet it (`scheduled-jobs`, formerly `hermes-scheduler`; `answer-engine-review`, formerly `bencium-aeo`). Brand marks, product colours and service identifiers in carried text are removed and listed as differences.
3. **A dated fact carries its source.** Reference text that states what a third party currently does (a retired feature, a limit, a crawler's name) links the primary page for each statement, gives the date it was checked, and quotes verbatim. The author fetches each page; a research tool's summary is not a source. Two readers each found a statement in the `toprank` reference that its own linked page contradicted.
4. **A large engine is fetched, not vendored.** A command that wraps a large upstream engine carries a pinned revision and archive digest and builds from the verified archive (`statcraft`). A patch is carried only until upstream has it. `statcraft` cannot build without the archive, so it is outside the `addons` job and its documents say so.
5. **What needs an unpublished service is left out, and said to be.** A subcommand that drives a private application is removed from the published command, and a collector that needs an operator's credentials is replaced by a documented file format (`toprank`). The README and `NOTICE` between them state what is not here.
6. **Glue moves to Rust when it is published.** A small script in another language that a Rust command starts is rewritten into that command where a maintained crate does the work, and compared with the original on test inputs; the differences are recorded.
7. **A project skill with no Agentbox ancestor gets a slot.** The compatibility catalogue holds an `overlay` slot for it, added at the end of the file, so that a project overlay carrying it builds (`browser-gpu`).
8. **A reader's notes that do not block are kept.** They are batched into a later change, because any edit after a clean reading needs another reading. From now on they are listed in the pull request that leaves them; those left so far are under open points.

**What the readings cost.** Each tranche took between one and five independent readings. The longest, at five, was the one with the most third-party text.

**Since that date.** On 28 December 2026, after `answer-engine-review`, the module `design` was added with `ui-ux-reference`, and the command family `uiux` with it: 66 skills in eighteen modules, 64 of the 117 in D29's register, 14 in its "publish with its tool" row, all of them waiting for a tool; 24 command families. The skill was `ui-ux-pro-max-skill`, the name of its source's repository and product, in the register and the compatibility catalogue; under point 2 it was renamed `ui-ux-reference` in the same change, with its catalogue slot, and its notices name the source and give its address. The tranche applied points 1, 5 and 6 and the first two sentences of point 2, and met one case the points do not name: data. The source's tables, about 1 MiB in 33 files, are carried unchanged in the command's directory with a digest for each that a test checks, as the Pele parser is under `commands/diagrams`, and compiled into the command; they are not an engine to build, so nothing is fetched. The third sentence of point 2 was not applied to them. The tables name other companies' design systems (seven style rows, among them Liquid Glass, Material 3 Expressive, Fluent 2, Shopify Polaris and Adobe Spectrum), use product names as keywords, and show code that fetches from `fonts.googleapis.com`, `cdnjs.cloudflare.com` and `cdn.jsdelivr.net`. Removing or rewording those rows would make the tables something other than the pinned files, and their digests could no longer show what they are; so they are unchanged, and the command's `NOTICE` lists what a sweep of all 33 found, by table and row. The two reference files carry none of the source's own marks; they name icon sets and platform guidelines as the source wrote them. The source's search script was not ported: the command is a new, smaller search, compared with that script on 45 queries, and the script's generator is left out and said to be. The change had three independent readings on 28 December 2026. The first found two blockers, both in text: search advice that did not work with this command, and this point about names. The second, of the answers, was clean, with notes. The third, after the rename and the answers to those notes, was clean. Also on 28 December 2026 a nineteenth module, `webdev`, was added with one skill, `web-decoy-tarpit`: a guide to a third-party program, written here and not from the register, with no command ([D40](web-decoys.md)). The tree then holds 67 skills in nineteen modules, 64 of them from the register and three written here; the "publish with its tool" row stays at 14 and the command families at 24. A fourth addition of 28 December 2026 is a twentieth module, `visualize`, with one skill of that name and the command family `visualize`: a launcher over a third party's lesson tool staged from a pinned, checksummed archive (points 1, 4, 5 and 6; the skill keeps the tool's name, disclosed, under point 2). The skill was written here and is not in the register, whose rows are unchanged. The tree then holds 68 skills in twenty modules, 64 of them from the register and four written here; the "publish with its tool" row stays at 14, and there are 25 command families. What it resolved and what it leaves open is under the open points below. A fifth addition of 28 December 2026 is the skill `video-production`, in the existing module `media`, with the command family `video`: `stratum-video`, ten local tools that check the plans, clips and joins of a video edit, assemble frame-exact cuts and retakes with FFmpeg, and write hash-backed receipts. The tree then holds 69 skills in twenty modules, 65 of them from the register and four written here; the "publish with its tool" row falls to 13, all of them waiting for a tool, and there are 26 command families, 24 of them with a manifest that the `addons` job builds. The private package held twenty-one programs with unprefixed names; the ten that the skill's catalogue entry named are published as the first argument of one program with the `stratum-` prefix (section 2), and the other eleven are not published (point 5): five belong to `codebase-video`, which stays in the row, and six serve no published skill. The tranche met the first case of first-party code that was itself adapted from a third party and said so only in source comments. Two modules named "Kinoloom (MIT)" with file names and no address or commit. The repository was found, the three files read at its latest commit and compared, and the commit, the licence file and the list of what follows it are in the command's `NOTICE` (point 1); the source's name stays in two provenance strings that receipts record, disclosed (point 2). What could not be established is in that `NOTICE` and under the open points. No shell or Python glue came with these ten programs, so point 6 did not apply; the skill's example script is new. The 29 tests that drive FFmpeg are marked ignored, as the practice for external tools has it, and were run by hand with FFmpeg 9.0.2. The change has not had an independent reading.

## Open points

- Who maintains the dated legal references published under D29, which this record does not settle.
- ~~Whether `bencium-aeo` is published under that name.~~ Decided by the owner on 28 December 2026: it is not. The skill was the project's own text under a third party's name, so by practice point 2 it is published as `answer-engine-review` in the module `seo`, and [D29's register](skill-modules.md#the-register) records the old name. The consuming project's copy, its catalogue entry and its routing fixtures still use the old name until it switches (phase 5).
- Whether unchanged carriage of the `uiux` data rows that name other companies' design systems, products and hosts is acceptable, when point 2 says such marks are removed and listed. The alternatives are to drop those rows and say so, losing the digest match with the source, or to hold the tables.
- One table of the source of `ui-ux-reference`, its React performance rules, was held back: its rows follow another publisher's guidelines and the source carries no notice from that publisher. The other publisher's skill file states the MIT licence. Carrying the table needs that origin recorded, or the rows written again.
- Whether the `uiux` command should gain the source's design-system generator, which the earlier private copy of the skill treated as its first step. It is some 2,300 lines of Python over a further table and was left out.
- **Resolved 28 December 2026: a lesson-building skill from the Visualize project** (<https://github.com/Aaryan1524/Visualize>), raised on 26 December 2026. The owner asked for an optional module and skill by the existing patterns. It is the module [`visualize`](../../skills/visualize/README.md) with [`commands/visualize`](../../commands/visualize/README.md): a launcher over the tool staged from the archive of commit `7acb74bc8aa800a1290f4f4fcf1f7b352c13e29b` (tag `v5.0.0`, MIT), checked by SHA-256, with its locked packages; nothing vendored and nothing changed (practice point 4). It is a workspace command and not a sidecar: a lesson is files the member edits, and a sidecar receives no workspace. The skill text is this project's own, because the upstream text directs an assistant to install at first use, to download a voice model and to publish to the project's gallery (practice point 5). Checked by hand on Node 22.23.3 with no browser; not run on Node 24, not seen in a browser, not in an image. What it left open is next.
- Visualize, for the owner:
  - **Narration.** Held. The tool fetches its voice model (Kokoro-82M, ONNX, 92 MB, Apache-2.0 by its card) from `huggingface.co` at run time and unpinned, and the narrator depends on `phonemizer` 1.2.1, an Apache-labelled package that is a build of eSpeak NG (GPL-3.0-or-later) without its source. Publishing narration means staging the model at a pinned revision, which needs a change in how the tool loads it or a change upstream, and providing eSpeak NG's source.
  - **A browser in the workspace image.** The picture checks need Chromium. Nothing installs one, and whether it starts headless in a hardened workspace was not tested. Without it a lesson with a hand-written 3D scene can be built only as a preview.
  - **Node 24.** The tool declares it; the node this was prepared on has Node 22.23.3. The workhorse toolchain's Node version decides whether the skill works there.
  - **The names.** The skill keeps the tool's name, disclosed (practice point 2). The module is also `visualize`, as the owner worded it, where other modules are named for their subject (`statistics`, `seo`); `lessons` would be the plain name.
  - **Loading another skill's object.** The tool loads no mesh or CAD file, so a lesson about a CAD or Sculta part is redrawn by hand. Its bundler would accept a scene that parses an embedded GLB with Three.js's own loader; that was not tried in a browser and no converter is published.
  - **The object room.** A lesson is proposed as a representation kind in [D38](physical-objects.md#proposed-amendment-of-28-december-2026-a-lesson-as-a-representation); not accepted, nothing built.
  - **Reading.** Read by someone else three times on 28 December 2026 (section 5, point 1). The first reading found four blockers: an argument check on `new-lesson` that `--` got round, so that a lesson could be written into the staged tree; a check of the staged tree that a made-up folder passed; three installed packages said to carry licence files they lack; and one sentence and three clauses of the skill that followed the tool's own manual. All four were corrected the same day, with the reader's notes. The second confirmed the tree check, the licence texts and the rewritten wording, and found one further way past the `new-lesson` folder check (a `..` behind a folder that does not exist) and one sentence that claimed more than was checked; both were corrected, and the command now looks at every place its tools are told to write to. The third found no blocker. It tried each tool's place to write (in the tree, through links, through `..`, with the option repeated, from a working directory inside the tree) and the temporary-folder variables, all refused with the tree still verifying; it staged twice to the pinned digest, compared Go's licence with its source and looked at the two staged pictures. Its notes, the case of a hard link into the tree among them, are answered in the same change together with a rebase onto the three additions above, which the same reader then checked in a fourth pass (the hard-link refusal tried on every checked option, a fresh staging to the pinned digest, the counts against the tree) and found no blocker. The tool's 526 files were searched, not read in full.
- `video-production` and `commands/video`, for the owner:
  - **Reading.** Read three times by someone else on 28 December 2026 (section 5, point 1). The first reading found nothing private published and no check weakened, and four blockers. `review-cut` passed a plan's media paths to FFmpeg as written, so a path shaped like a URL was fetched and one beginning with a dash was taken as an option. `seam-qa` replaced an existing file named as its receipt. `prompt-lint --out` and the output directory of `review-cut` accepted a path outside the root. And the `NOTICE` said a search had found nothing in Kinoloom that the window planner follows, when Kinoloom states the same two grids under the same names. All four were corrected the same day in the program, not in its documents, together with the reader's notes: a symbolic link out of the root, three arithmetic panics, `--help` with status 1 on five tools, whole files read to be hashed, and the same two path faults in the `generation-cache` crate's command, which are now checked before the crate runs. The second reading confirmed those corrections and found two more ways out of the root. `generation-cache store` wrote through a symbolic link one level below the cache directory, which the first correction did not look at, and `lookup` and `key` did not check the cache at all; the cache is now walked for every subcommand and refused if it holds a link at any level. And a playlist or concat list inside the root, named as a clip, made FFmpeg read the files it listed, outside the root included, with only the list hashed; a production file must now be one Matroska, WebM, MP4 or QuickTime file, enforced by FFmpeg's own `-format_whitelist` on every call and by a check of the container name. The reader's notes were answered in the same change: an absolute path through a `--root` that is itself a link, a dangling link reported without its name, and the wrap of a window seed at 2^64, which is the seed scheme's definition and is now documented. The same reader then read those answers a third time and found no blocker: it could not get round either guard, and a Matroska file it made whose segment information names a neighbouring file was decoded by FFmpeg 9.0.2 without that file being opened. It left four notes for later: FFmpeg writes a log wherever the operator's own `FFREPORT` variable says, a ledger that is a hard link to a ledger elsewhere is appended to, the cache is walked on every call, and no job compiles the stated Rust 1.89. A change that runs FFmpeg inside the `stratum-sandbox` box is to follow and answers the first of them.
  - **The same faults upstream.** All of those faults are in the private source this came from, and the published program is now stricter than it. The corrections are in `src/paths.rs`, `src/media.rs` and each tool's command line, and can be carried back.
  - **What stays a limit.** Only two container families are read, so a clip in any other (AVI, MXF, MPEG-TS, a bare WAV) is converted first; the list can grow one demuxer at a time, each after checking that it opens no second file. That FFmpeg's Matroska demuxer opens none was taken from its help, which lists no option for it, and not tried; the QuickTime case was tried. A path is checked and then opened by name, so a file or link swapped in between is not caught; closing that needs descriptors held from the check to the use, and FFmpeg opens by name. `seam-qa` decodes a cut's whole audio stream into memory, near 1 GB for an hour. `review-cut` and `render-cache` leave a partial output directory, without `complete.json`, when they fail after creating it. `scene-exchange` and `contract-check` take plain paths, as they did. The README states each.
  - **The adaptation's history.** The Kinoloom passages were adapted in Agentbox, whose repository is private and was not read. The `NOTICE` compares the published code with Kinoloom's latest commit; when the adaptation was made, and from which commit, is not recorded here.
  - **One program for ten.** The ten tools became the first argument of `stratum-video`. The consuming project's skill, catalogue entry and any script that calls `stitch` or `seam-qa` by name change when it switches (phase 5). Ten prefixed programs would be the alternative.
  - **Two presets named for models.** `window-plan` keeps the presets `ltx` and `h3`, frame grids only. Kinoloom states the same two window grids under the same two names at the pinned commit (`tool/chain_engine.py` line 579, `tool/chain_graphs.py` lines 54 to 61, `studio_chain_core.py` lines 6 to 15 in its LTX node pack, `videolab/configs/h3.proven.json` line 14), and the `NOTICE` now says so. The private source attributes nothing in the planner to Kinoloom, and the rest of the planner (the history grid 17k+1, the repeated first frame, the padded last window, the chained keys) is not in Kinoloom's tree, so the planner reads as independent work that shares two published grids; whether the grids came from Kinoloom or from the models' own descriptions is not known. Neither was checked against its model's documentation (practice point 3 asks for the primary page), so the documents state them as unverified and point to the `generic` grid. Kinoloom's README says the model it calls MiniMax H3 is licensed for use only outside certain territories, the United Kingdom among them; that was not checked against the licence. The owner may prefer to drop the `h3` preset, which would change the plan hash of any plan made with it.
  - **Inputs nobody here writes.** `prompt-lint` reads film and performance plans, `scene-exchange compile` an observation, and `render-cache` render receipts and a revision report. Their writers are one project's applications and are not published; the formats are documented in the skill's reference instead (point 5). Whether those three are worth publishing without a writer is a judgement.
  - **The audio source needs a picture.** `stitch` reads its approved audio from a file that also has a video stream; a bare audio file is refused with a message about video. Left as it was; it reads like an oversight.
  - **The crate.** `generation-cache` 0.1.0 on crates.io, which `stratum-video` depends on, gives a private repository as its address. Used on its own it follows a symbolic link out of its root and appends its receipt line to any file `--receipt` names; `stratum-video` checks the paths and the ledger before the crate runs and refuses a cache that holds a symbolic link at any level, and the crate wants the same correction in a later version.
  - **`codebase-video`** waits, for the reasons in [D29's register](skill-modules.md#the-register).
- When the consuming project switches each published family (phase 5). Its copies of `toprank` and `statcraft` now differ from the published ones.
- Seven notes from readers of `statcraft` and `toprank` did not block and were left for a later change:
  - `statcraft`: the notice and skill should say that `RUN` and `CALL` take a quoted command id; "StatCraft's authors are not affiliated" should read "maintainers"; the licence section of `commands/README.md` names one exception to the default licence and omits `statcraft` and the other families under MIT or Apache-2.0.
  - `toprank`: the command README's list of page-checker issues omits a JSON-LD value that is neither an object nor an array; the `llms.txt` study has a newer version of its record with the same figures; the README opens "Two commands" above three bullets; the skill notice's description of the changed keyword passage omits a dropped clause.
- The WS-04 diagram topic counts the catalogue's slots as verified at an earlier commit and needs a re-stamp.
