# Project extensions

[Back to Stratum](../../README.md#skills-and-extensions) · [Install a supervised application](pod-applications.md) · [Choose a deployment model](../design/extensions.md)

These examples describe what a project can supply. They depend on the selected workspace image, catalogue, local tools and member grants. Installing the node alone does not install these workflows.

**What works in my workspace?** Run `stratum-skills check` inside a workhorse workspace. The report lists missing commands, credentials, MCP servers and sidecars. The current [workhorse profile](../crates/stratum-skills.md#individual-hub-services) checks each hub service separately, so a stopped search engine leaves other tools available. Use `stratum app capabilities` on the member client to see which installed services are ready. A skill cannot grant itself access to an application or a pod folder. Operators can [connect private applications alongside shared tools](pod-applications.md#per-member-workhorse-stores) in each member’s workspace. The [local extension test](pod-applications.md#check-a-local-extension) checks signed calls, isolation between members and removal after a service stops. Run it with your project catalogue to check which workflows lose access and which shared skills remain available.

**Start from published skills.** This repository publishes optional [skill modules](../../skills/README.md) that need only public tools. Add one to a store with `stratum-skills build --module`; [the builder page](../crates/stratum-skills.md#skill-modules) says how it combines with a catalogue and a project overlay.

**Bring your own workflows.** Projects can [build a standalone catalogue](../crates/stratum-skills.md#named-applications) or [replace a skill](../crates/stratum-skills.md#reviewed-project-replacements) in the [migration catalogue](../../deploy/skills/catalogue.toml). A workflow names an application once. The builder selects the installation bound to each member. For example, a project can render a handbook and check source citations locally, then request drafting help through an approved model service. The local steps still work offline.

**Test a skill change.** A project can package a local evaluator with a [workspace skill](../crates/stratum-skills.md). Try a patch and a rewrite on the same tasks, pick one on validation results and check it against the original on unseen tasks. The optional [Dream review](pod-applications.md) application can record a plan and paired outcomes while the member keeps private examples and traces locally.

**Resume a workflow.** A project can bundle a checkpoint tool with a skill. For example, one coding session maps a component, a second reviews the map for defects and a third ranks the fixes. Each receives the complete previous result. After a disconnect, the member can check which step was interrupted before retrying it. A single assistant can also resume a numbered task plan with a project-supplied client. The client can check whether the same code passed both tests and security review before advancing a sprint.

**Review overnight improvements.** A project can rotate repositories through a calendar job, compare two revisions on a separate evaluator and trace each reported gain to its receipts. The latest allocation stays separate until reviewed. Merging needs its own authority.

**Ask for a second opinion.** A project can offer a Codex review command alongside interactive tabs. A member selects the lines to share, checks the prepared question and approves one consultation. The member can cancel the request or inspect the answer before changing any code. This uses the member’s own [Codex login](../crates/stratum-gateway.md#wiring-into-a-workspace), outside the model gateway.

A project can also split work between a member and an operator. For example, a member prepares a PyTorch training run in a coding workspace. The operator reviews the inputs and runs the job on one device. The member checks the returned weights against the receipt without needing a GPU or Docker socket.

<details>
<summary>Coding, architecture and testing</summary>

- Members can compare Claude Code and Codex usage by day, model and session. The optional `stratum-usage` command reads selected local logs and leaves prompts and tool arguments out of the report.
- A project can use [SPARC](https://gist.github.com/ruvnet/27ee9b1dc01eec69bc270e2861aa2c05) to carry a feature through specification, pseudocode, architecture, refinement and completion. Each phase records the evidence needed for the next handoff.
- Developers can test several Python solutions against the same local cases. A member can separately approve a capped set of model requests and review the returned code before execution.
- Members can turn a completed run into a short lesson for future tasks. Only approved advice enters private memory. Conflicting evidence lowers its rank and can remove it from active search.
- Members can verify a reusable Python function against tests and a separate example. A private helper library preserves each version and returns the source for review.
- Coding assistants can load a project’s engineering guidance at startup. Planning and design review work even when a workspace lacks the compiler needed for implementation.
- Architects can check which Rust and npm packages a member has locally before planning a migration. The catalogue reads manifests without importing packages.
- Developers can scan a local source snapshot for secrets and configuration errors. A project can report locations and rule IDs while keeping matched text private.
- Projects can inspect HTTP payment challenges offline. An optional operator-side consumer reserves a member budget before settlement and limits proof replay to one GET.
- An operator can check a private Google Cloud deployment and return the IAP audience to a project without sharing cloud credentials.
- Engineers can check that each task links to a specification, then benchmark a change in their own workspace. The experiment journal keeps measurements separate from the source code.
- Teams can render Mermaid diagrams offline and check each code citation against the Git revision a diagram describes. Before requesting an independent model review, members can inspect the exact diagrams and call count.
- Game developers can review a project without an editor and run headless Godot checks where the engine is installed.

</details>

<details>
<summary>Machine learning and research</summary>

- With the optional `stratum-lab` command, members can prepare PyTorch runs and CUDA kernel tests. The member edition checks the job digest and each returned file against the operator’s receipt.
- A project can add an Unsloth image for private LoRA and QLoRA training. Members can check a returned GGUF file against its receipt and record the model with Selvedge.
- Model operators can check checkpoint identity, replay routing decisions offline and estimate compute costs from a member’s rate card.
- Developers can ask a local model to select a category or score evidence. Sending public inputs to an external model needs a separate grant.
- Researchers can keep variables across Python experiments in a private kernel, verify results in a fresh notebook, cross-check statistics, typeset the results and detect changes to the data behind a published claim. Authors can also check citations and the contents of a submission package.
- Researchers can index a collection of local captions offline and request public source searches separately.

</details>

<details>
<summary>Maps, CAD and simulation</summary>

- Map makers can turn a local map extract into a world archive. A member can approve online map retrieval and elevation separately.
- Map reviewers can inspect layers and render a map in a private QGIS session while the operator keeps editing and Python execution disabled.
- Building designers can estimate floor area from a seat count and check furniture schedules locally without connecting a shared spreadsheet.
- Mechanical designers can work offline with a project-supplied CAD toolchain. One model can produce a STEP file, a dimensioned PDF, load plots and a CPU render. A separate slicer can prepare local print files for the operator to review.
- Animators can compare two physics exports and check each pose at its original sample time in Blender. A separate operator job can supply the trajectory without giving workspace members access to the GPU host.
- Solar planners can size an array offline, then use a private Blender scene to check winter shadows.
- Unreal teams can prepare a single editor action for operator review and check the result against a project checkpoint.

</details>

<details>
<summary>Design, publishing and review</summary>

- Developers can inspect an approved HTTPS preview in a private browser and diagnose CORS without exposing a host gateway.
- Designers can search local palettes and type pairings, save page overrides and audit layouts in a private browser.
- Frontend teams can scan for native browser alternatives and check FAQ markup against page text offline. Members supply the optional commands through their project catalogue.
- Authors can review draft prose and metadata, render explanatory animations and typeset books with a member-provided toolchain. These tasks can run offline.
- Editors can cut footage and time captions from local recordings. They can request synthetic narration separately through an approved speech application.
- Publishing teams can review local search reports and page metadata. An optional credential broker collects read-only Search Console snapshots on the operator host. The workspace needs no Google key or Google egress for this workflow.
- Members with an approved Reddit application can read public threads through an optional workspace tool. The glossary works offline.
- Reviewers can check contract quotations offline. A member can separately authorise public authority lookups or provide a private identity to sign an approved PDF revision.

</details>

**Grant only the actions a task needs.** A project can give a reviewer browser snapshots, Blender viewport captures and ComfyUI queue status. Form input, Python execution and render submission each require separate grants. Service credentials for search and private mail can stay on the host.

**Choose tools independently.** The [workhorse profile](../../deploy/workhorse/profile.toml) checks each optional MCP command when a workspace attaches. A missing dependency disables only the affected tool. The source of these four is [commands/workspace-tools](../../commands/workspace-tools/README.md) and their skills are the module [workspace-tools](../../skills/workspace-tools/README.md); a project builds the binaries it wants into its image. Members still need permission to use external services.

| Workspace command | What it does | Also needs |
|---|---|---|
| `stratum-imagemagick` | Process local images | `magick` |
| `stratum-web-summary` | Summarise a public page with the member’s model | Egress and model gateway sockets |
| `stratum-gemini-url-context` | Send approved public URLs to Google for analysis | Egress socket and member account |
| `stratum-reddit` | Read public discussions | Egress socket and approved OAuth app |

**Keep interactive work private.** Projects can run Blender, QGIS and ComfyUI independently, with a separate process and Unix socket for each installation. The broker checks grants on each call. A reviewer can check a render queue, capture a viewport or inspect a map without access to a shared desktop.

A project can also [bundle its own command](../../deploy/README.md#workhorse-toolchain-images) and declare it in a skill. For example, a strategy map can render locally with a single executable. A report that embeds the map can require the TeX toolchain separately.

**Reuse a workhorse toolchain.** [Stage the workspace](../../deploy/README.md#workhorse-toolchain-images) from a trusted image digest and the project's own skills. You can update the workspace binaries, profiles and applications without installing the original build host's tools.
