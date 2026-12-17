<img src="assets/stratum-hero.svg" width="100%" alt="Stratum by dreamlab. Personal pods. Shared compute.">

# Stratum

**One machine. Many people. Everyone keeps their own data.**

Stratum turns a Linux host into a shared home for personal data, scheduled jobs and AI coding workspaces. The operator invites members and approves software. Each member signs in with a Nostr key that stays on their device. They choose which folders an app can use in their [Solid pod](https://solidproject.org/) and can withdraw access while a job is running. The operator has root and can read stored data. [Who you trust](#who-you-trust) explains the limits.

**Rust** · **AGPL-3.0-only** · [Alpha.28 release](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.28) · [Set up a node](docs/quick-start.md) · [Open the TUI](#operator-tui) · [Host results](#maturity)

## At a glance

<img src="assets/tour/at-a-glance.svg" width="100%" alt="Six features on one host, from personal data and scheduled work to federation and recovery.">

[Your pod](#your-pod-under-your-key) · [Vault sync](#notes-that-follow-you) · [Sealed jobs](#applications-as-sealed-jobs) · [AI workspaces](#ai-coding-workspaces) · [Skills and extensions](#skills-and-extensions) · [Federation](#nodes-that-talk-to-each-other) · [Operations](#operations-you-can-account-for)

<a id="where-it-stands"></a>

## Operator TUI

Use `stratum tui` to check a node without changing it. Start on **Status** to see whether the signer and pod are reachable. Switch to **Audit** to investigate a change or **Upgrade** to compare versions.

<a href="assets/tour/tui.svg"><img src="assets/tour/tui.svg" width="100%" alt="Read-only terminal demo. Status shows a ready node with a pinned DID and no exchange check. Help lists the keys. Upgrade compares the node and client."></a>

[Open the animation at full size](assets/tour/tui.svg). The frames come from the terminal renderer with example data. At release time, the TUI tests used a simulated terminal and SSH connection. The tour slows down the splash so you can read it.

### Federated System, Activity, Coding and Applications

| Key | View | What you can do |
|---|---|---|
| `9` | **System** | Follow 3D ridges of CPU, memory, GPU load and I/O. Open the detail view for temperatures, power and per-card VRAM. |
| `0` | **Activity** | Compare load and, on peers that share them, counts of active, stuck and errored sessions, tool calls and failures. |
| `C` | **Coding** | Start Codex, Claude Code, OpenCode or Antigravity locally, or attach to your private member workspace. |
| `A` | **Applications** | Review grants and tools. Confirm withdrawal or reapproval of a catalogue entry. |

Use `[` and `]` to change hosts, and `f` or Enter to switch between 3D and detail. Activity detail includes recent hardware samples and up to two hours of recorded history. [Coding and member keys](crates/stratum-node-cli/README.md#coding)

These tabs are in the source build. The published alpha.28 client has eight tabs. To get all twelve, install from this repository and use your usual connection command.

```sh
cargo install --git https://github.com/DreamLab-AI/stratum --locked --force stratum-node-cli
```

By default the panels read the SSH host. A Linux host without a feed shows its own counters. If another host collects peer readings, add `--telemetry-ssh receiver.example` to your usual `stratum tui` command. [Hardware sources and trust](crates/stratum-node-cli/README.md#hardware-panels)

### Connect to an existing node

Install the client on your own machine. Use a terminal at least 80 columns by 24 rows. Verify the SSH host key and get the node DID from a trusted record. Replace the example login, DID and path with your own. Keep the operator key on your machine with mode `0600`.

```sh
cargo install stratum-node-cli --version 0.1.0-alpha.28 --locked
stratum tui --ssh alice@host.example \
  --expect-node 'did:nostr:<node hex>' \
  --key-file ~/.config/stratum/operator.nsec
```

SSH forwards the remote loopback admin port (default `7460`). The node reports its own DID. The pin checks that label, and the SSH host key identifies the host. This command skips the extra deployment check and says so on screen. If you have a settled exchange directory from the matching `stratum-deploy` flow, add `--exchange DIR` for that check. [Connection and trust checks](crates/stratum-node-cli/README.md#stratum-tui)

| Keys | Action |
| --- | --- |
| `1` to `4` | Status, Members, Invites, Backups |
| `5` to `8` | Federation, Workspace, Audit, Upgrade |
| `Tab` / `Shift+Tab`, `j` / `k` | Change view, scroll |
| `r`, `c` | Refresh, reconnect and recheck identity |
| `?`, `q` | Help, quit |

Use `--no-splash` to go straight to the tabs. For a bounded page of audit events in a shell, use `stratum audit tail`.

## How it works

### Your pod, under your key

Open the [front page](docs/web-surface.md) to upload a note, fetch a report or manage an application. A NIP-07 browser extension signs each request, just as the CLI signs with your local key file. The gate checks membership and the signature. The pod server enforces the folder permissions.

<p align="center"><img src="assets/tour/pod.svg" width="800" alt="Signed requests from your computer or browser pass through the gate. A visitor without a key can only fetch a validated public profile card."></p>

The public exception is `profile/card.jsonld`. The gate serves it unsigned only while it names the owner and nobody else. The [browser trial](docs/evidence/web-surface/host-run.md) used a test signing provider. PodKey itself still awaits a host trial.

### Notes that follow you

Edit a folder in Obsidian or another editor. [`stratum vault`](docs/vault-sync.md) mirrors it into your pod. A push writes the manifest last, so an interrupted upload leaves the previous revision readable. The pod stores files by hash, which means you cannot share a single note by name.

<p align="center"><img src="assets/tour/vault-sync.svg" width="800" alt="Two copies of a notes folder sync through a pod. When both edit Plan.md, the local edit survives in a separate conflict file."></p>

If both copies change the same note, sync keeps both versions and exits with code `69`. Merge the edits by hand, delete the conflict file and sync again.

<details>
<summary>Watch the vault conflict play out in a terminal</summary>

<img src="assets/tour/vault-terminal.svg" width="100%" alt="Two folders sync three notes, make competing edits to One.md and keep a conflict copy at revision 3.">

Shortened output from the host run, with names changed and comments added.

</details>

### Applications as sealed jobs

Run an approved image on demand or [schedule it](docs/scheduled-jobs.md) with a cron expression such as `30 6 * * *` and `--tz Europe/London`. After downtime, Stratum makes up at most the latest missed run, or skips it with `--missed skip`. Each installation runs one job at a time.

The source build also supports [one-off jobs](docs/scheduled-jobs.md#run-once-at-a-future-utc-minute). For example, `--calendar "once 2030-01-01T02:00Z" --missed skip` schedules one report and skips it if the node is more than five minutes late.

A project can tie the next run to the previous result. For example, a nightly review job can require the SHA-256 of the last saved rotation before changing the queue. The [calendar extension test](docs/scheduled-jobs.md#test-a-local-calendar-extension) checks this handoff with a member upload between scheduled runs.

#### One report, two folders

Suppose you want a daily inventory of files. The bundled [report application](crates/stratum-report/manifests/report.json) lists one folder and writes a JSON digest into another. It needs no access to your private notes.

<img src="assets/tour/sealed-job.svg" width="100%" alt="The report job reads reports-input/ with GET and HEAD. Its grant also allows GET, HEAD and PUT in reports/ for the JSON result.">

1. **The operator approves the image** by ID. You review the two changes to your pod's access rules and sign them on your device.
2. **The runner starts the job** with a read-only root and no network interface. A socket connects it to a proxy that checks the run's lease. The signer holds a separate key for this installation.
3. **You fetch the result** from `reports/`. Run `stratum app withdraw <installation>` to stop active work, remove the grant and destroy the installation key.

**Supervised sidecars** in the source build let you keep a tool available between calls. Install it once, see when it is ready with `stratum app capabilities`, then call it from the CLI or an MCP client. You can stop it while keeping the grant. [Try the echo sidecar and connect an assistant](docs/pod-applications.md).

The [quick start](docs/quick-start.md) walks through this example. Other apps can request [secrets](docs/scheduled-jobs.md#secrets) once per run. [Outbound access](docs/scheduled-jobs.md#approved-egress) defaults to off and requires a manifest declaration, operator approval, an enabled node and member consent.

<details>
<summary>Follow the lease, secret and egress sockets through a run</summary>

<p align="center"><img src="assets/tour/job-anatomy.svg" width="800" alt="A scheduled job reaches its granted folders through a lease socket and a signing proxy. Only approved destinations can be reached through a separate egress service."></p>

</details>

### AI coding workspaces

**From a laptop**, use the HTTPS gate and your registered member key (mode `0600`). Replace the example origin with the one your operator gave you. The client signs requests locally.

```sh
export STRATUM_ORIGIN=https://stratum.example
export STRATUM_KEY_FILE="$HOME/.config/stratum/member.nsec"
stratum app capabilities
stratum attach project
```

`app capabilities` lists your installed services. `attach project` opens or resumes a private tmux session called `project`. Omit the name for `main`. Press `Ctrl-b d` to detach, then repeat the attach command to return. The session name does not select a repository or grant access to another node.

A single [TOML profile](docs/workspace-defaults.md) supplies tools and instructions to Claude Code, Codex, agy and OpenCode. The operator can [mount named projects](docs/project-mounts.md) into the workspace.

<p align="center"><img src="assets/tour/workspace.svg" width="800" alt="Four coding tools share one profile. Unix sockets connect the workspace to the egress proxy, sidecars, MCP hub, personal memory and model gateway."></p>

The workspace has no network interface. The MCP hub runs tools on the host, and the model gateway holds provider keys and meters use per member. The [host trial](docs/evidence/step-4f/alpha20-host-run.md) saw three tools list the configured servers. It did not show agy doing so or a request reaching a model provider.

### Skills and extensions

A coding assistant can learn a workflow from a skill, call a tool in a sidecar or leave recurring work to a calendar job. The project can release each extension independently of the node.

| When you need to… | Choose | Example |
|---|---|---|
| Teach several coding assistants the same procedure | [Workspace skill](docs/crates/stratum-skills.md) | Review a pull request against its exact commit |
| Run a tool beside the member’s files | [Optional workspace command](docs/crates/stratum-skills.md#optional-workspace-commands) | Resize a set of project images with ImageMagick |
| Keep a tool ready for interactive use | [Supervised sidecar](docs/pod-applications.md) | Check a Markdown snapshot or compare paired test results |
| Coordinate parallel work | [Member application](docs/pod-applications.md#per-member-workhorse-stores) | Reserve independent tasks and review results in a private pod before combining them |
| Run a bounded task at a set time | [Calendar job](docs/scheduled-jobs.md) | Rotate a nightly review queue or check a weekly batch of podcast evidence in the member’s pod |
| Share an expensive local service | [Operator broker](docs/design/extensions.md) | Meter model or speech calls per installation |
| Look up library documentation | [Member application binding](docs/crates/stratum-skills.md#named-applications) | Resolve a public library and check which version the documentation covers |

**What works in my workspace?** Run `stratum-skills check` inside a workhorse workspace. The report lists missing commands, credentials, MCP servers and sidecars. The current [workhorse profile](docs/crates/stratum-skills.md#individual-hub-services) checks each hub service separately, so a stopped search engine leaves other tools available. Use `stratum app capabilities` on the member client to see which installed services are ready. A skill cannot grant itself access to an application or a pod folder. Operators can [connect private applications alongside shared tools](docs/pod-applications.md#per-member-workhorse-stores) in each member’s workspace. The [local extension test](docs/pod-applications.md#check-a-local-extension) checks signed calls, isolation between members and removal after a service stops. Run it with your project catalogue to check which workflows lose access and which shared skills remain available.

**Bring your own workflows.** Projects can [build a standalone catalogue](docs/crates/stratum-skills.md#named-applications) or [replace a skill](docs/crates/stratum-skills.md#reviewed-project-replacements) in the [Agentbox migration catalogue](deploy/skills/catalogue.toml). A workflow names an application once. The builder selects the installation bound to each member. For example, a project can render a handbook and check source citations locally, then request drafting help through an approved model service. The local steps still work offline.

**Test a skill change.** A project can package a local evaluator with a [workspace skill](docs/crates/stratum-skills.md). Try a patch and a rewrite on the same tasks, pick one on validation results and check it against the original on unseen tasks. The optional [Dream review](docs/pod-applications.md) application can record a plan and paired outcomes while the member keeps private examples and traces locally.

**Resume a workflow.** A project can bundle a checkpoint tool with a skill. For example, one coding session maps a component, a second reviews the map for defects and a third ranks the fixes. Each receives the complete previous result. After a disconnect, the member can check which step was interrupted before retrying it. A single assistant can also resume a numbered task plan with a project-supplied client. The client can check whether the same code passed both tests and security review before advancing a sprint.

**Review overnight improvements.** A project can rotate repositories through a calendar job, compare two revisions on a separate evaluator and trace each reported gain to its receipts. The latest allocation stays separate until reviewed. Merging needs its own authority.

**Ask for a second opinion.** A project can offer a Codex review command alongside interactive tabs. A member selects the lines to share, checks the prepared question and approves one consultation. The member can cancel the request or inspect the answer before changing any code. This uses the member’s own [Codex login](docs/crates/stratum-gateway.md#wiring-into-a-workspace), outside the model gateway.

A project can also split work between a member and an operator. For example, a member prepares a PyTorch training run in a coding workspace. The operator reviews the inputs and runs the job on one device. The member checks the returned weights against the receipt without needing a GPU or Docker socket.

<details>
<summary>Coding, architecture and testing</summary>

- Members can compare Claude Code and Codex usage by day, model and session. The optional `stratum-usage` command reads selected local logs and leaves prompts and tool arguments out of the report.
- A project can use SPARC to carry a feature through specification, pseudocode, architecture, refinement and completion. Each phase records the evidence needed for the next handoff.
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

**Choose tools independently.** The [workhorse profile](deploy/workhorse/profile.toml) checks each optional MCP command when a workspace attaches. A missing dependency disables only the affected tool. Projects supply the binaries and reviewed skills. Members still need permission to use external services.

| Workspace command | What it does | Also needs |
|---|---|---|
| `stratum-imagemagick` | Process local images | `magick` |
| `stratum-web-summary` | Summarise a public page with the member’s model | Egress and model gateway sockets |
| `stratum-gemini-url-context` | Send approved public URLs to Google for analysis | Egress socket and member account |
| `stratum-reddit` | Read public discussions | Egress socket and approved OAuth app |

**Keep interactive work private.** Projects can run Blender, QGIS and ComfyUI independently, with a separate process and Unix socket for each installation. The broker checks grants on each call. A reviewer can check a render queue, capture a viewport or inspect a map without access to a shared desktop.

A project can also [bundle its own command](deploy/README.md#workhorse-toolchain-images) and declare it in a skill. For example, a strategy map can render locally with a single executable. A report that embeds the map can require the TeX toolchain separately.

**Reuse a workhorse toolchain.** [Stage the workspace](deploy/README.md#workhorse-toolchain-images) from a trusted image digest and the project's own skills. You can update the workspace binaries, profiles and applications without installing the original build host's tools.

### Nodes that talk to each other

Each administrator signs an introduction naming the peer, direction and message kinds. Nodes accept messages only from introduced peers. Each message is wrapped for its recipient and travels over TLS 1.3 with hybrid post-quantum key exchange.

<p align="center"><img src="assets/tour/nodes.svg" width="800" alt="A named person on node B signs a request. Node A checks the memory grant and sends a wrapped answer through the relay. Node B deletes the answer after it is read."></p>

For temporary notes in native tenant memory, set [a lifetime in seconds](docs/crates/stratum-memory.md#tenant-entry-expiry) with `memory_store`. Expiry hides the entry from future reads, including grant requests. Stored copies can remain in backups.

With a [memory grant](docs/memory-grants.md), you choose one person, the namespaces they may read and an expiry. The asking node holds the answer in plaintext until it is read. Share only material you would entrust to that operator.

### Operations you can account for

Stewards can invite people. Operators can also suspend access and free a departed member’s workspace slot. A hash-chained audit log records administrative changes, secret releases and egress use. Check [signed RVF exports](docs/rvf-exports.md) offline.

<p align="center"><img src="assets/tour/operations.svg" width="800" alt="The audit chain links each administrative change to the previous one. Encrypted backups include pods but exclude workspaces. An upgrade compares state before and after recreating the runner and node."></p>

[Back up and restore](deploy/README.md#back-up) with age encryption. Restore runs offline, with verification before startup. To run [several nodes on one host](deploy/host/README.md#several-nodes-on-one-host-stratum-instance), give each its own instance file.

## Maturity

Stratum is **alpha software**. Three nodes [migrated to alpha.28](docs/evidence/step-5/alpha28-host-run.md), including one with two active calendar schedules. The [host ledger](docs/status.md#maturity) separates automated coverage from real deployments. The vault trial covered a handful of notes on one machine. The time-zone trial awaits the 2027 clock changes. See the [external source review](docs/review/2026-12-external-review.md) for findings and their disposition.

**Upgrading from alpha.27? Back up first.** Alpha.28 moves the store from schema 10 to 11. The change is one way. Rollback requires restoring the backup. Upgrade `stratum` and `stratum-deploy` together if you use both. Read the [upgrade guide](deploy/README.md) and [outstanding host checks](deploy/README.md#what-has-not-been-run-on-a-host-alpha28).

## Get started

<a id="setting-up"></a>

Start with a headless Linux host running systemd, cgroup v2 and Docker Compose. [Set up a node and run the report app](docs/quick-start.md) to claim the node, configure backups and invite your first member. For configuration help, [`stratum guide`](docs/guided-setup.md) lets a model propose changes for you to check. The experimental [`stratum-deploy`](docs/crates/stratum-deploy.md) handles host preparation, image builds and the host side of a claim paired with `stratum connect`. It still awaits a real host trial.

## Who you trust

Members control their pod permissions and can export their data. The operator can suspend a member, back up the node and restore it, and every such change is audited.

The operator has root on the host and can read data stored there. Members who need confidentiality from the operator should encrypt that data on their own devices. Backups hold every pod; workspaces are scratch storage and are left out.

These limits apply even when the node is working as intended.

- The MCP hub is shared by the whole node and suits a node with one operator. It authenticates callers by socket owner and file mode.
- A job granted a member's workspace slot can read harness logins stored in it, unless the operator keeps them outside the slot (`--workspace-auth-root`).
- Federation payloads are encrypted on a classical curve inside the hybrid TLS link, so federation is designed to carry no secrets. The answers to a memory grant travel this way, and rest in plaintext on the asking node until read, so grant only memory you would share on those terms. [Details](docs/memory-grants.md)
- The operator can read every application secret, since they hold root. A compromised controller cannot read a stored secret, but it can plant or replace one and can have one released to a job it chooses. An application given a secret can send it anywhere it can reach, so rotate the credential if you doubt the application. [Details](docs/scheduled-jobs.md#secrets)
- Egress limits destination names and ports. It cannot control what answers there. A job that can reach a destination can send it anything it can read, secrets included. A compromised controller can allow any destination for a run. The operator sees the metadata of the traffic. [Details](docs/scheduled-jobs.md#approved-egress)

## Resources

- [Deployment and recovery guide](deploy/README.md) · [Command-line reference](crates/stratum-node-cli/README.md) · [Crate documentation](docs/crates/)
- [Capabilities in full](docs/capabilities.md) · [Host status ledger](docs/status.md)
- [Design decisions](docs/design/ADR.md) · [Domain model](docs/design/DDD.md) · [Earlier architecture diagrams](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum)
- [Releases](https://github.com/DreamLab-AI/stratum/releases) · [Security reporting](SECURITY.md) · [Licence](LICENSE)
- [Roadmap](docs/design/roadmap.md) · [Feature contracts](docs/expectations/) · [Host evidence](docs/evidence/)
