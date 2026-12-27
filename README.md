<p align="center">
  <img src="docs/media/stratum-hero.gif" width="100%" alt="Stratum — Personal pods. Shared compute. Animated layers of a shared node.">
</p>

# Stratum

**A shared Linux node for private coding workspaces, personal data and scheduled jobs.**

Attach from a laptop, leave a build running and pick it up from another terminal. Each member signs in with a Nostr key, keeps files in a [Solid pod](https://solidproject.org/) and grants apps access to selected folders. The operator controls the host and approves the software. [Read the trust model](#who-you-trust) before inviting members.

[Set up a node](docs/guides/quick-start.md) · [Join a workspace](#ai-coding-workspaces) · [Explore the operator TUI](#operator-tui) · [Architecture diagrams](docs/diagrams/README.md) · [Release history](https://github.com/DreamLab-AI/stratum/releases)

<img src="assets/tour/terminal.gif" width="100%" alt="Four sample peers orbit a globe with CPU and memory readings. A capybara cycles through eight poses in a hot spring, then a terrain scene scrolls past.">

*The optional animation tab, rendered with synthetic readings.* The federation scene follows host telemetry. The voice character and terrain run locally. [See how the tab works](docs/diagrams/workspace/03-the-session-plane.md#ws-036-optional-animation-tab) · [Reproduce this preview](assets/tour/render-terminal.py)

### Try it from a checkout

Run the animation with Cargo in a UTF-8 terminal. No account or running node is needed for the character and terrain.

```sh
./deploy/workspace/stratum-animate voice
```

Press **1** for federation, **2** for the capybara, **V** for the next pose, **3** for terrain, **Space** to pause and **Q** to quit. [Install it in a workspace](docs/guides/workspace-defaults.md#terminal-animations) to see available peers. [View a static workspace diagram](assets/tour/workspace.svg).

**Rust** · **AGPL-3.0-only** · [Alpha.31 release](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.31) · [Host results](#maturity)

**What changed in alpha.31.** The optional catalogue grew from 12 to 64 skills. The [module list](skills/README.md) shows what an operator can build. Check the workspace commands as well as the skills before planning a session. The [host results](#maturity) cover earlier releases.

## Hand a review to another member

Suppose a build finishes after you disconnect. Attach again, save the report in a pod folder and grant the review application access to that folder. Keep the source checkout and unrelated notes outside the grant. Give the reviewer access through an authorised client. They can read the exported evidence without attaching to your terminal.

| If the reviewer can… | Check next |
|---|---|
| Sign in but cannot open the report | Which identity holds the grant, which folder it covers and whether the application is approved |
| Read the report but cannot repeat the check | The revision, command, tool versions and optional modules on the second node |
| See host activity but cannot find the result | The job output and its destination. Telemetry shows resource use and cannot tell you whether the test passed. |

[SystemScape](https://github.com/DreamLab-AI/systemscape) can read a mounted federation feed. The [forum kit](https://github.com/DreamLab-AI/nostr-rust-forum) can collect a signed review. Each needs its own configuration.

## At a glance

[Your pod](#your-pod-under-your-key) · [Vault sync](#notes-that-follow-you) · [Sealed jobs](#applications-as-sealed-jobs) · [AI workspaces](#ai-coding-workspaces) · [Skills and extensions](#skills-and-extensions) · [Federation](#nodes-that-talk-to-each-other) · [Operations](#operations-you-can-account-for)

| I want to… | Start here | First check |
|---|---|---|
| Code on an existing node | [Member workspace](#ai-coding-workspaces) | List installed services and attach to a private session |
| Monitor a host or its peers | [Operator TUI](#operator-tui) | Verify the node identity and open System |
| Run my own node | [Set up a Linux host](#get-started) | Claim the node and run the example report |
| Add a tool for my team | [Skills and applications](#skills-and-extensions) | Test a signed call and check isolation between members |

<a id="where-it-stands"></a>

## Operator TUI

Start on **Status** to check the node identity, signer and pod. Use **Audit** to investigate a change. For member coding alone, [attach directly](#ai-coding-workspaces) with a member key. You do not need an operator key for that path.

<a href="assets/tour/console.svg"><img src="assets/tour/console.svg" width="100%" alt="Three source-build panels with example data. System shows hardware ridges, Activity shows load and session counts, and Coding offers local tools or a private member session."></a>

[View the source tour](assets/tour/console.svg) · [Watch the alpha.28 Status, Help and Upgrade demo](assets/tour/tui.svg)

The source tour uses cropped terminal frames with sample telemetry and a sample working directory. The controls below describe this checkout. **The published alpha.28 client has eight tabs.** Install `0.1.0-alpha.29` from crates.io or build from this checkout for all twelve.

### Federated System, Activity, Coding and Applications

| Key | View | What you can do |
|---|---|---|
| `9` | **System** | Follow 3D ridges of CPU, memory, GPU load and I/O. Open the detail view for temperatures, power and per-card VRAM. |
| `0` | **Activity** | Compare load and, on peers that share them, counts of active, stuck and errored sessions, tool calls and failures. |
| `C` | **Coding** | Start Codex, Claude Code, OpenCode or Antigravity locally, or attach to your private member workspace. |
| `A` | **Applications** | Review grants and tools. Confirm withdrawal or reapproval of a catalogue entry. |

Use `[` and `]` to change hosts, and `f` or Enter to switch between 3D and detail. Activity detail includes recent hardware samples and up to two hours of recorded history. [Coding and member keys](crates/stratum-node-cli/README.md#coding)

System and Activity poll while visible, normally every 15 seconds. Opening Help pauses polling. Camera movement stays local. The SSH host supplies local counters when no feed is available. If a different host collects peer readings, use `--telemetry-ssh receiver.example`. [Telemetry and trust](crates/stratum-node-cli/README.md#hardware-panels)

### Connect to an existing node

Install the client on your own machine. Use a terminal at least 80 columns by 24 rows. Verify the SSH host key and get the node DID from a trusted record. Replace the example login, DID and path with your own. Keep the operator key on your machine with mode `0600`.

From the repository root, install the checkout and check which executable your shell finds. Cargo normally places it under `~/.cargo/bin`.

```sh
cargo install --locked --force --path crates/stratum-node-cli
command -v stratum
stratum tui --help
```

Then connect as the operator.

```sh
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

Open the [front page](docs/guides/web-surface.md) to upload a note, fetch a report or manage an application. A NIP-07 browser extension signs each request, just as the CLI signs with your local key file. The gate checks membership and the signature. The pod server enforces the folder permissions.

<p align="center"><img src="assets/tour/pod.svg" width="800" alt="Signed requests from your computer or browser pass through the gate. A visitor without a key can only fetch a validated public profile card."></p>

The public exception is `profile/card.jsonld`. The gate serves it unsigned only while it names the owner and nobody else. The [browser trial](docs/evidence/web-surface/host-run.md) used a test signing provider. PodKey itself still awaits a host trial.

### Notes that follow you

Edit a folder in Obsidian or another editor. [`stratum vault`](docs/guides/vault-sync.md) mirrors it into your pod. A push writes the manifest last, so an interrupted upload leaves the previous revision readable. The pod stores files by hash, which means you cannot share a single note by name.

<p align="center"><img src="assets/tour/vault-sync.svg" width="800" alt="Two copies of a notes folder sync through a pod. When both edit Plan.md, the local edit survives in a separate conflict file."></p>

If both copies change the same note, sync keeps both versions and exits with code `69`. Merge the edits by hand, delete the conflict file and sync again.

<details>
<summary>Watch the vault conflict play out in a terminal</summary>

<img src="assets/tour/vault-terminal.svg" width="100%" alt="Two folders sync three notes, make competing edits to One.md and keep a conflict copy at revision 3.">

Shortened output from the host run, with names changed and comments added.

</details>

### Applications as sealed jobs

Run an approved image on demand or [schedule it](docs/guides/scheduled-jobs.md) with a cron expression such as `30 6 * * *` and `--tz Europe/London`. After downtime, Stratum makes up at most the latest missed run, or skips it with `--missed skip`. Each installation runs one job at a time.

The source build also supports [one-off jobs](docs/guides/scheduled-jobs.md#run-once-at-a-future-utc-minute). For example, `--calendar "once 2030-01-01T02:00Z" --missed skip` schedules one report and skips it if the node is more than five minutes late.

A project can tie the next run to the previous result. For example, a nightly review job can require the SHA-256 of the last saved rotation before changing the queue. The [calendar extension test](docs/guides/scheduled-jobs.md#test-a-local-calendar-extension) checks this handoff with a member upload between scheduled runs.

#### One report, two folders

Suppose you want a daily inventory of files. The bundled [report application](crates/stratum-report/manifests/report.json) lists one folder and writes a JSON digest into another. It needs no access to your private notes.

<img src="assets/tour/sealed-job.svg" width="100%" alt="The report job reads reports-input/ with GET and HEAD. Its grant also allows GET, HEAD and PUT in reports/ for the JSON result.">

1. **The operator approves the image** by ID. You review the two changes to your pod's access rules and sign them on your device.
2. **The runner starts the job** with a read-only root and no network interface. A socket connects it to a proxy that checks the run's lease. The signer holds a separate key for this installation.
3. **You fetch the result** from `reports/`. Run `stratum app withdraw <installation>` to stop active work, remove the grant and destroy the installation key.

**Supervised sidecars** in the source build let you keep a tool available between calls. Install it once, see when it is ready with `stratum app capabilities`, then call it from the CLI or an MCP client. You can stop it while keeping the grant. [Try the echo sidecar and connect an assistant](docs/guides/pod-applications.md).

The [quick start](docs/guides/quick-start.md) walks through this example. Other apps can request [secrets](docs/guides/scheduled-jobs.md#secrets) once per run. [Outbound access](docs/guides/scheduled-jobs.md#approved-egress) defaults to off and requires a manifest declaration, operator approval, an enabled node and member consent.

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

A single [TOML profile](docs/guides/workspace-defaults.md) supplies tools and instructions to Claude Code, Codex, agy and OpenCode. The operator can [mount named projects](docs/guides/project-mounts.md) into the workspace.

<p align="center"><img src="assets/tour/workspace.svg" width="800" alt="Four coding tools share one profile. Unix sockets connect the workspace to the egress proxy, sidecars, MCP hub, personal memory and model gateway."></p>

The workspace has no network interface. The MCP hub runs tools on the host, and the model gateway holds provider keys and meters use per member. The [host trial](docs/evidence/step-4f/alpha20-host-run.md) saw three tools list the configured servers. It did not show agy doing so or a request reaching a model provider.

### Skills and extensions

A coding assistant can learn a workflow from a skill, call a tool in a sidecar or leave recurring work to a calendar job. The project can release each extension independently of the node.

<img src="assets/tour/application.svg" width="100%" alt="Ada and Sam install the same notes tool. Each installation has a private key, queue and grant for its own folder.">

**Try a sidecar.** Follow the [local extension test](docs/guides/pod-applications.md#check-a-local-extension) to make a signed call, check that a second member cannot use the first member’s installation and see what happens when the service stops.

| When you need to… | Choose | Example |
|---|---|---|
| Teach several coding assistants the same procedure | [Workspace skill](docs/crates/stratum-skills.md) | Review a pull request against its exact commit |
| Start from published skills | [Skill modules](skills/README.md) | Build a store with the GitHub and engineering modules |
| Run a tool beside the member’s files | [Optional workspace command](docs/crates/stratum-skills.md#optional-workspace-commands) | Resize a set of project images with ImageMagick |
| Keep a tool ready for interactive use | [Supervised sidecar](docs/guides/pod-applications.md) | Check a Markdown snapshot or compare paired test results |
| Coordinate parallel work | [Member application](docs/guides/pod-applications.md#per-member-workhorse-stores) | Reserve independent tasks and review results in a private pod before combining them |
| Run a bounded task at a set time | [Calendar job](docs/guides/scheduled-jobs.md) | Rotate a nightly review queue or check a weekly batch of podcast evidence in the member’s pod |
| Share an expensive local service | [Operator broker](docs/design/extensions.md) | Meter model or speech calls per installation |
| Look up library documentation | [Member application binding](docs/crates/stratum-skills.md#named-applications) | Resolve a public library and check which version the documentation covers |

**Check what is installed.** Run `stratum app capabilities` with your member identity. Inside a coding workspace, run `stratum-skills check` to find missing commands, services and credentials. A skill teaches a procedure. It cannot give itself permission to run a tool.

**Published skills.** Seventeen optional [skill modules](skills/README.md) hold 64 skills: GitHub workflows, engineering, CAD, circuit simulation, ontology authoring and queries, solar site screening, architecture and interiors guides, statistics, search reviews, scheduling, workspace image, web summary, Gemini, Reddit and transcript tools, quick 3D shapes, 3D print preparation, diagrams, documents, manuscript, citation and legal research checks with PDF signing, and media. Forty of them need [workspace commands](commands/README.md) published here, and one more, `ontology-augment`, uses one where it is installed. These are the first add-ons under D36. None is installed by default. Choose modules when building a store with `stratum-skills build --module`. Three modules of 12 skills were released in `0.1.0-alpha.30`; `0.1.0-alpha.31` adds fifty-two more. The usage command is available on crates.io. Diagrams, papers, reports, the planning and experiment tools, the candidate comparison, handoff and skill tuning tools, the local review and terrain jobs, the CAD toolchain, the print slicer's selector, the shape renderer, the circuit simulator's runner, the ontology reader, the solar planner, the schedule reviewer, the workspace tools, the diagram review tool, the Codex companion, the architecture tools, the statistics runner and the search report tools build from source. None has been mounted in a workspace on a host. [The decision](docs/design/skill-modules.md) records which skills were considered and why the rest are not published.

[Explore project extensions](docs/guides/extension-examples.md) for coding reviews, private browser sessions, model routing, maps, CAD, publishing and scheduled improvement proposals. Projects supply these separately. The [catalogue builder](docs/crates/stratum-skills.md#named-applications) binds each workflow to the member’s installation.

### Nodes that talk to each other

Each administrator signs an introduction naming the peer, direction and message kinds. Nodes accept messages only from introduced peers. Each message is wrapped for its recipient and travels over TLS 1.3 with hybrid post-quantum key exchange.

**Choose what to share.** Use a [personal grant](docs/guides/memory-grants.md) for scoped reads across nodes. For a shared notebook, [team memory](docs/guides/team-memory.md) supports readers, contributors and curators behind a trusted broker. It runs separately from personal recall.

<p align="center"><img src="assets/tour/nodes.svg" width="800" alt="A named person on node B signs a request. Node A checks the memory grant and sends a wrapped answer through the relay. Node B deletes the answer after it is read."></p>

For temporary notes in native tenant memory, set [a lifetime in seconds](docs/crates/stratum-memory.md#tenant-entry-expiry) with `memory_store`. Expiry hides the entry from future reads, including grant requests. Stored copies can remain in backups.

With a [memory grant](docs/guides/memory-grants.md), you choose one person, the namespaces they may read and an expiry. The asking node holds the answer in plaintext until it is read. Share only material you would entrust to that operator.

### Operations you can account for

Stewards can invite people. Operators can also suspend access and free a departed member’s workspace slot. A hash-chained audit log records administrative changes, secret releases and egress use. Check [signed RVF exports](docs/guides/rvf-exports.md) offline.

<p align="center"><img src="assets/tour/operations.svg" width="800" alt="The audit chain links each administrative change to the previous one. Encrypted backups include pods but exclude workspaces. An upgrade compares state before and after recreating the runner and node."></p>

[Back up and restore](deploy/README.md#back-up) with age encryption. Restore runs offline, with verification before startup. To run [several nodes on one host](deploy/host/README.md#several-nodes-on-one-host-stratum-instance), give each its own instance file.

## Maturity

Stratum is **alpha software**. Three nodes [migrated to alpha.28](docs/evidence/step-5/alpha28-host-run.md), including one with two active calendar schedules. The [host ledger](docs/status.md#maturity) separates automated coverage from real deployments. The vault trial covered a handful of notes on one machine. The time-zone trial awaits the 2027 clock changes. See the [external source review](docs/reviews/2026-12-external-review.md) for findings and their disposition.

**Nothing new in alpha.31 has been run on a host.** `0.1.0-alpha.31` is the latest pre-release, on GitHub and crates.io; it adds no store schema change ([upgrade notes](deploy/README.md#upgrading-from-010-alpha30)).

**Upgrading from alpha.27? Back up first.** Alpha.28 moves the store from schema 10 to 11. The change is one way. Rollback requires restoring the backup. Upgrade `stratum` and `stratum-deploy` together if you use both. Read the [upgrade guide](deploy/README.md) and [outstanding host checks](deploy/README.md#what-has-not-been-run-on-a-host-alpha28).

## Get started

<a id="setting-up"></a>

Start with a headless Linux host running systemd, cgroup v2 and Docker Compose. [Set up a node and run the report app](docs/guides/quick-start.md) to claim the node, configure backups and invite your first member. For configuration help, [`stratum guide`](docs/guides/guided-setup.md) lets a model propose changes for you to check. The experimental [`stratum-deploy`](docs/crates/stratum-deploy.md) handles host preparation, image builds and the host side of a claim paired with `stratum connect`. It still awaits a real host trial.

## Who you trust

Members control their pod permissions and can export their data. The operator can suspend a member, back up the node and restore it, and every such change is audited.

The operator has root on the host and can read data stored there. Members who need confidentiality from the operator should encrypt that data on their own devices. Backups hold every pod; workspaces are scratch storage and are left out.

These limits apply even when the node is working as intended.

- The MCP hub is shared by the whole node and suits a node with one operator. It authenticates callers by socket owner and file mode.
- A job granted a member's workspace slot can read harness logins stored in it, unless the operator keeps them outside the slot (`--workspace-auth-root`).
- Federation payloads are encrypted on a classical curve inside the hybrid TLS link, so federation is designed to carry no secrets. The answers to a memory grant travel this way, and rest in plaintext on the asking node until read, so grant only memory you would share on those terms. [Details](docs/guides/memory-grants.md)
- The operator can read every application secret, since they hold root. A compromised controller cannot read a stored secret, but it can plant or replace one and can have one released to a job it chooses. An application given a secret can send it anywhere it can reach, so rotate the credential if you doubt the application. [Details](docs/guides/scheduled-jobs.md#secrets)
- Egress limits destination names and ports. It cannot control what answers there. A job that can reach a destination can send it anything it can read, secrets included. A compromised controller can allow any destination for a run. The operator sees the metadata of the traffic. [Details](docs/guides/scheduled-jobs.md#approved-egress)

## Resources

- [Documentation index](docs/README.md) · [Deployment and recovery guide](deploy/README.md) · [Command-line reference](crates/stratum-node-cli/README.md) · [Crate documentation](docs/crates/)
- [Capabilities in full](docs/capabilities.md) · [Host status ledger](docs/status.md)
- [Design decisions](docs/design/ADR.md) · [Domain model](docs/design/DDD.md) · [Diagrams](docs/diagrams/README.md) · [Earlier architecture diagrams](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum)
- [Releases](https://github.com/DreamLab-AI/stratum/releases) · [Security reporting](SECURITY.md) · [Licence](LICENSE)
- [Roadmap](docs/design/roadmap.md) · [Feature contracts](docs/expectations/) · [Host evidence](docs/evidence/)
