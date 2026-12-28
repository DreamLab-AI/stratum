<p align="center">
  <img src="docs/media/stratum-hero.gif" width="100%" alt="Stratum — Personal pods. Shared compute. Animated layers of a shared node.">
</p>

<div align="center">

# Stratum

### One machine. Many people. Everyone keeps their own data.

**A shared Linux node for private AI coding workspaces, member-owned Solid pods, sealed scheduled jobs and federated collaboration.**

**Rust** (`unsafe` forbidden) · **AGPL-3.0-only** · [`v0.1.0-alpha.31`](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.31) · **64 optional skills (17 modules)** · [Host results](#maturity)

[Try the animation](#see-it-in-your-terminal) · [At a glance](#at-a-glance) · [Operator TUI](#operator-tui) · [Capabilities](#capabilities-tour) · [VisionFlow](#where-stratum-sits-in-visionflow) · [Get started](#get-started) · [Trust model](#who-you-trust)

</div>

Stratum turns a single Linux host into a sovereign multi-tenant node. Attach from a laptop, leave a build or agent session running, and pick it up from another terminal. Each member brings a `did:nostr` key, owns a personal [Solid pod](https://solidproject.org/), and signs grants that decide which approved applications may read or write specific folders. The operator runs the host, invites members and approves software — with every administrative action recorded in a hash-chained audit log.

## See it in your terminal

<img src="assets/tour/terminal.gif" width="100%" alt="Four sample peers orbit a globe with CPU and memory readings. A capybara cycles through eight poses in a hot spring, then a terrain scene scrolls past.">

*The optional workspace animation tab, rendered with synthetic telemetry.* The federation globe tracks live peer readings; the voice character and terrain run locally. [How the tab works](docs/diagrams/workspace/03-the-session-plane.md#ws-036-optional-animation-tab) · [Reproduce this preview](assets/tour/render-terminal.py)

Run it straight from a checkout in any UTF-8 terminal — no account or running node required for the character and terrain scenes:

```sh
./deploy/workspace/stratum-animate voice
```

Press **1** for federation, **2** for the capybara, **V** for the next pose, **3** for terrain, **Space** to pause and **Q** to quit. [Install it in a workspace](docs/guides/workspace-defaults.md#terminal-animations) to connect live peers, or [view the static workspace diagram](assets/tour/workspace.svg).

## At a glance

<p align="center">
  <img src="assets/tour/at-a-glance.svg" width="800" alt="Map of six capabilities on one Linux host: your Solid pod, sealed scheduled jobs, AI coding workspaces, vault sync, federated nodes and accountable operations.">
</p>

[Your pod](#your-pod-under-your-key) · [Vault sync](#notes-that-follow-you) · [Sealed jobs](#applications-as-sealed-jobs) · [AI workspaces](#ai-coding-workspaces) · [Skills & extensions](#skills-and-extensions) · [Federation](#nodes-that-talk-to-each-other) · [Operations](#operations-you-can-account-for)

| I want to… | Start here | First check |
|---|---|---|
| Code on an existing node | [AI coding workspaces](#ai-coding-workspaces) | List installed services (`stratum app capabilities`) and attach to a private session |
| Monitor a host and its peers | [Operator TUI](#operator-tui) | Verify the node DID and open **System** (`9`) or **Activity** (`0`) |
| Run my own node | [Get started](#get-started) | Claim the Linux host and run the bundled report job |
| Add tools and skills for a team | [Skills and extensions](#skills-and-extensions) | Build a store from the optional skill modules or register a supervised sidecar |

<a id="where-it-stands"></a>

## Operator TUI

Start on **Status** to verify the node identity, signer and pod; use **Audit** to inspect administrative history; or jump straight to live 3D hardware ridges, session activity, coding tools and application grants. Members who only need coding workspaces can [attach directly](#ai-coding-workspaces) with a member key — no operator key needed.

<a href="assets/tour/console.svg"><img src="assets/tour/console.svg" width="100%" alt="Three Operator TUI panels showing System hardware ridges, Activity session counts and load, and Coding workspace launchers."></a>

[View the full console tour](assets/tour/console.svg) · [Watch the Status, Help and Upgrade demo](assets/tour/tui.svg)

### Twelve tabs across host operations and federation

| Key | View | What you can do |
|---|---|---|
| `1`–`4` | **Status, Members, Invites, Backups** | Inspect node DID, signer and pod health; manage membership, steward invites and encrypted backups |
| `5`–`8` | **Federation, Workspace, Audit, Upgrade** | Manage peer introductions, workspace slots, hash-chained audit logs and coordinated upgrades |
| `9` | **System** | Follow 3D ridges of CPU, memory, GPU load and I/O; press `f` for temperatures, power and per-card VRAM |
| `0` | **Activity** | Compare host load and peer counts of active, stuck and errored sessions, tool calls and failures |
| `C` | **Coding** | Launch Claude Code, Codex, OpenCode or Antigravity locally, or attach to a private member workspace |
| `A` | **Applications** | Review application grants and tools; withdraw or reapprove catalogue entries |

Use `[` and `]` to switch hosts, `Tab` / `Shift+Tab` and `j` / `k` to navigate, `r` / `c` to refresh or reconnect, and `?` / `q` for help or quit. System and Activity poll every 15 seconds while visible and accept `--telemetry-ssh receiver.example` when another host aggregates peer feeds. [Hardware panels & coding reference](crates/stratum-node-cli/README.md#coding)

### Connect from your machine

Install `stratum-node-cli` locally (Rust, terminal ≥ 80×24) and keep your operator key at mode `0600`:

```sh
cargo install --locked --force --path crates/stratum-node-cli
stratum tui --ssh alice@host.example \
  --expect-node 'did:nostr:<node hex>' \
  --key-file ~/.config/stratum/operator.nsec
```

SSH forwards the remote loopback admin port (default `7460`) while pinning both the SSH host key and the node's `did:nostr`. Add `--exchange DIR` when using a settled `stratum-deploy` exchange directory, `--no-splash` to skip the splash screen, or run `stratum audit tail` in a shell. [Connection & trust checks](crates/stratum-node-cli/README.md#stratum-tui)

## Capabilities tour

### Your pod, under your key

Every member receives a personal Solid pod (powered by [`solid-pod-rs`](https://github.com/DreamLab-AI/solid-pod-rs)) behind a gate that verifies membership and NIP-98 signatures on every request. Sign in from the CLI with your local key file, or open the [web front page](docs/guides/web-surface.md) with a NIP-07 browser extension such as PodKey — no passwords, no cookies.

<p align="center">
  <img src="assets/tour/pod.svg" width="800" alt="Signed requests from your computer or browser pass through the gate to your Solid pod. Unsigned visitors can only fetch a validated public profile card.">
</p>

- **Owner-signed folder grants:** Applications read or write only the folders you authorise. Withdrawing a grant immediately halts running work and destroys the installation key.
- **Strict public exception:** Only `profile/card.jsonld` is served unsigned, and only while it names the owner and nobody else.
- **Cross-origin pod access:** Operator-approved web apps (such as a federated forum or knowledge workspace) reach your pod with the same signed browser requests.

### Notes that follow you

Edit a Markdown vault in Obsidian, [Vellum](https://github.com/DreamLab-AI/vellum-markdown-editor) or [Ontomark](https://github.com/DreamLab-AI/ontomark), and mirror it through your pod with [`stratum vault`](docs/guides/vault-sync.md). Pushes write the manifest last so interrupted uploads never corrupt the last clean revision.

<p align="center">
  <img src="assets/tour/vault-sync.svg" width="800" alt="Two copies of a notes folder sync through a pod. Competing edits to the same note preserve both copies in a separate conflict file.">
</p>

When two devices edit the same note concurrently, sync preserves both copies in a separate conflict file and exits with code `69` so nothing is silently overwritten.

<details>
<summary>Watch a vault conflict play out in a terminal</summary>

<img src="assets/tour/vault-terminal.svg" width="100%" alt="Two folders sync three notes, make competing edits to One.md and keep a conflict copy at revision 3.">

</details>

### Applications as sealed jobs

Run approved rootless OCI images on demand, on a cron schedule (`30 6 * * * --tz Europe/London`), or as [one-off UTC jobs](docs/guides/scheduled-jobs.md#run-once-at-a-future-utc-minute) (`--calendar "once 2030-01-01T02:00Z" --missed skip`). Jobs can chain against the SHA-256 of the previous saved output for deterministic nightly handoffs.

#### One report, two folders

The bundled [report application](crates/stratum-report/manifests/report.json) inventories one pod folder and writes a JSON digest into another, without touching private notes:

<img src="assets/tour/sealed-job.svg" width="100%" alt="The report job reads reports-input/ with GET and HEAD and writes its JSON digest to reports/ under a scoped grant.">

1. **Operator approves the image** by digest; you inspect the two ACL changes and sign the grant on your device.
2. **Runner launches a sealed container** with a read-only root and no network interface. A Unix socket connects it to the lease-checked pod proxy; the signer holds a dedicated installation key.
3. **Fetch results or withdraw cleanly:** Read outputs from `reports/`, or run `stratum app withdraw <installation>` to stop active runs, revoke the grant and destroy the key.

- **Supervised sidecars:** Keep interactive tools warm between calls (`stratum app capabilities`) for CLI or MCP clients, and stop them without losing their grant ([guide](docs/guides/pod-applications.md)).
- **Scoped secrets & approved egress:** Apps can request one-shot [secrets](docs/guides/scheduled-jobs.md#secrets) per run. [Outbound egress](docs/guides/scheduled-jobs.md#approved-egress) is off by default and requires manifest declaration, operator approval, node opt-in and member consent.

<details>
<summary>Follow the lease, secret and egress sockets through a run</summary>

<p align="center">
  <img src="assets/tour/job-anatomy.svg" width="800" alt="A scheduled job reaches granted pod folders through a lease socket and signing proxy, and approved destinations only through a separate egress service.">
</p>

</details>

### AI coding workspaces

Attach from a laptop over the HTTPS gate with your member key (`0600`) to resume a persistent private tmux session:

```sh
export STRATUM_ORIGIN=https://stratum.example
export STRATUM_KEY_FILE="$HOME/.config/stratum/member.nsec"
stratum app capabilities
stratum attach project
```

A single [TOML workspace profile](docs/guides/workspace-defaults.md) configures **Claude Code**, **Codex**, **Antigravity (`agy`)** and **OpenCode** with consistent tools, skills and instructions, while the operator mounts [named projects](docs/guides/project-mounts.md) into the slot.

<p align="center">
  <img src="assets/tour/workspace.svg" width="800" alt="Four coding tools share one workspace profile. Unix sockets connect the networkless workspace to the egress proxy, sidecars, MCP hub, personal memory and model gateway.">
</p>

The workspace itself has **no network interface**. All external reach flows over explicit Unix sockets to the host MCP hub, metered model gateway (which holds provider API keys outside the container), personal memory store, supervised sidecars and approved egress proxy.

### Skills and extensions

Extend a node cleanly without rebuilding its core. Every member installation gets its own key, queue and folder grant:

<img src="assets/tour/application.svg" width="100%" alt="Ada and Sam install the same application. Each installation has a private key, queue and grant for its own pod folder.">

| When you need to… | Choose | Example |
|---|---|---|
| Teach every coding harness the same workflow | [Workspace skill](docs/crates/stratum-skills.md) | Review a pull request against its exact commit |
| Start from first-party packaged workflows | [Skill modules](skills/README.md) | Build a store with `stratum-skills build --module` |
| Run a CLI tool beside workspace files | [Workspace commands](commands/README.md) | CAD, SPICE simulation, ontology queries, diagram checks, PDF signing |
| Keep an interactive tool warm | [Supervised sidecar](docs/guides/pod-applications.md) | Markdown snapshot checks or paired evaluation tools |
| Coordinate parallel agent work | [Member application](docs/guides/pod-applications.md#per-member-workhorse-stores) | Reserve independent tasks and review outputs in a private pod |
| Run bounded work on a schedule | [Calendar job](docs/guides/scheduled-jobs.md) | Nightly review queues or weekly corpus verification |
| Share a local GPU or speech service | [Operator broker](docs/design/extensions.md) | Meter model or speech calls per installation |

**64 optional skills across 17 modules (new in `alpha.31`).** Nothing is installed by default — operators pick modules with `stratum-skills build --module` and verify bindings with `stratum-skills check`. The published catalogue spans GitHub workflows, engineering, CAD, circuit simulation, ontology authoring/queries, solar screening, architecture/interiors, statistics, SEO reviews, scheduling, workspace MCP/transcript tools, 3D shapes, 3D print prep, diagrams, documents, manuscript/citation/legal research with PDF signing, and media ([module list](skills/README.md) · [workspace commands](commands/README.md) · [selection decision](docs/design/skill-modules.md)). The source tree has three modules more than that release: `design`, an offline lookup of interface design references; `webdev`, a guide to running a third-party web decoy server on a site the operator owns; and `visualize`, step-through visual lessons as single offline HTML files. The `media` module has one skill more than that release: `video-production`, checks and frame-exact assembly for a local video edit. Projects can supply private overlays separately ([extension examples](docs/guides/extension-examples.md)).

### Nodes that talk to each other

Administrators sign peer introductions naming the remote node, direction and allowed message kinds. Unintroduced peers are rejected. Payloads are wrapped for their recipient and travel over TLS 1.3 with hybrid post-quantum key exchange.

<p align="center">
  <img src="assets/tour/nodes.svg" width="800" alt="A member on node B signs a memory query. Node A checks the memory grant and returns a wrapped answer through the relay. Node B deletes the answer after it is read.">
</p>

- **Personal memory grants:** Share specific namespaces with one named person until a chosen expiry ([guide](docs/guides/memory-grants.md)).
- **Expiring tenant notes:** Set a lifetime in seconds via `memory_store` to hide temporary notes from future reads and grant queries ([docs](docs/crates/stratum-memory.md#tenant-entry-expiry)).
- **Shared team memory:** Run a separate brokered team notebook with reader, contributor and curator roles ([guide](docs/guides/team-memory.md)).

### Operations you can account for

Stewards invite members; operators suspend access and reclaim departed workspace slots. A hash-chained audit log tracks administrative changes, secret releases and egress use, with offline verification for [signed RVF exports](docs/guides/rvf-exports.md).

<p align="center">
  <img src="assets/tour/operations.svg" width="800" alt="Hash-chained audit log, age-encrypted pod backups excluding scratch workspaces, and verified in-place upgrades.">
</p>

Backups use `age` encryption and restore offline with cryptographic verification before startup ([backup & restore](deploy/README.md#back-up)). Run multiple isolated nodes on one host using per-instance files ([multi-instance guide](deploy/host/README.md#several-nodes-on-one-host-stratum-instance)).

## Where Stratum sits in VisionFlow

Stratum is the **agent runtime and multi-tenant node** of the [VisionFlow](https://github.com/DreamLab-AI/VisionFlow) estate, replacing the retired single-operator Nix runtime (`agentbox`, [ADR-2026](https://github.com/DreamLab-AI/VisionFlow/blob/main/docs/adr/ADR-2026-agentbox-to-stratum.md)).

| Sibling repository | How it connects with Stratum |
|---|---|
| [solid-pod-rs](https://github.com/DreamLab-AI/solid-pod-rs) (`0.5.0-alpha.30`) | Supplies the Solid pod server built into Stratum member pods |
| [nostr-rust-forum](https://github.com/DreamLab-AI/nostr-rust-forum) (`1.0.0-beta.29`) | Consumes Stratum's published node and animation crates (`alpha.31`) for cross-federation BBS text, capybara voice and telemetry views; provides signed governance surfaces |
| [SystemScape](https://github.com/DreamLab-AI/systemscape) (`0.5.1`) | Reads mounted Stratum federation telemetry feeds (`systemscape --federation /run/telemetry`) in 3D ridges and session-city replays |
| [VisionClaw](https://github.com/DreamLab-AI/VisionClaw), [Ontomark](https://github.com/DreamLab-AI/ontomark) & [Loom](https://github.com/DreamLab-AI/loom) | Knowledge-graph authoring, ontology compilation (`0.17.2`) and grounded retrieval workflows run inside Stratum coding workspaces |
| [VisionCraft](https://github.com/DreamLab-AI/visioncraft), [Sealmap](https://github.com/DreamLab-AI/sealmap) & [dream-engine](https://github.com/DreamLab-AI/dream-engine) | Expectation-driven engineering, code-review evidence receipts and measured improvement loops integrated as workspace skills and jobs |
| [Codescape](https://github.com/DreamLab-AI/codescape) & [Vellum](https://github.com/DreamLab-AI/vellum-markdown-editor) | 3D code exploration and local Markdown editing alongside synced member vaults |
| `dreamlab-stratum` *(private)* | DreamLab's own deployment overlay adding private browser sessions, local speech, Blender/QGIS sidecars and member hosts |

## Get started

<a id="setting-up"></a>

Start on a headless Linux host with systemd, cgroup v2 and Docker Compose:

1. Follow the [quick start guide](docs/guides/quick-start.md) to claim the node, configure encrypted backups, invite a member and run the bundled report job.
2. Use [`stratum guide`](docs/guides/guided-setup.md) for model-assisted configuration proposals you review before applying.
3. For automated host preparation and image builds paired with `stratum connect`, see the experimental [`stratum-deploy`](docs/crates/stratum-deploy.md) tool.

## Maturity

Stratum is **alpha software** (`0.1.0-alpha.31` on GitHub and crates.io). We separate automated test coverage from live host proof in the [host status ledger](docs/status.md#maturity) and track review findings in the [December 2026 external source review](docs/reviews/2026-12-external-review.md).

- **Proven on real hosts:** Three nodes [migrated to `alpha.28`](docs/evidence/step-5/alpha28-host-run.md) (including active calendar schedules). Install, membership, pods, isolated jobs, workspace slots and audit chains have host-trial evidence.
- **Partial or source-only coverage:**
  - `0.1.0-alpha.31` adds 52 optional skills (64 total across 17 modules) and workspace commands with no store schema change ([upgrade notes](deploy/README.md#upgrading-from-010-alpha30)); nothing new in `alpha.31` or the 17 skill modules has yet been mounted on a live host.
  - The 12-tab Operator TUI is in `alpha.29+` / crates.io (`alpha.28` shipped 8 tabs).
  - The web front-page [browser trial](docs/evidence/web-surface/host-run.md) used a test signing provider (PodKey host trial pending); the [workspace trial](docs/evidence/step-4f/alpha20-host-run.md) verified three harnesses listing MCP servers (not `agy` or live upstream provider traffic); vault sync was tested with a small folder on one host; time-zone DST transitions await 2027 clock changes; `stratum-deploy` awaits a full host trial.
- **Upgrading from `alpha.27` or earlier? Back up first.** `alpha.28` performs a one-way store migration from schema 10 to 11. Upgrade `stratum` and `stratum-deploy` together and read the [upgrade guide](deploy/README.md) and [outstanding host checks](deploy/README.md#what-has-not-been-run-on-a-host-alpha28).

## Who you trust

Members control their pod permissions and can export their data. Operators can suspend members, back up and restore the node, and every administrative action is audited.

Because the operator holds root on the host and can read host-stored data, members who require confidentiality from the operator should encrypt sensitive files client-side before upload. Backups include all pods and exclude scratch workspaces.

These boundaries apply even when every component is working as intended:

- **Shared MCP hub:** Runs node-wide and authenticates callers by socket owner and file mode; suited to a single-operator host.
- **Workspace harness logins:** A job granted a member's workspace slot can read harness credentials stored inside it unless separated via `--workspace-auth-root`.
- **Federation payloads:** Encrypted on a classical curve inside the hybrid post-quantum TLS transport and held in plaintext on the asking node until read; federation is not designed to carry secrets ([details](docs/guides/memory-grants.md)).
- **Application secrets:** Root can read stored secrets; a compromised controller cannot read them directly but could substitute or trigger release to a chosen job, and any job with egress can exfiltrate what it reads ([details](docs/guides/scheduled-jobs.md#secrets)).
- **Approved egress:** Constrains destination names and ports, not remote behaviour; the operator observes traffic metadata ([details](docs/guides/scheduled-jobs.md#approved-egress)).

## Resources

- **Guides & reference:** [Documentation index](docs/README.md) · [Deployment & recovery](deploy/README.md) · [CLI reference](crates/stratum-node-cli/README.md) · [Crate docs](docs/crates/) · [Skill modules](skills/README.md) · [Workspace commands](commands/README.md)
- **Architecture & evidence:** [Capabilities in full](docs/capabilities.md) · [Host status ledger](docs/status.md) · [Design decisions (ADR)](docs/design/ADR.md) · [Domain model (DDD)](docs/design/DDD.md) · [Diagrams](docs/diagrams/README.md) · [Feature contracts](docs/expectations/) · [Host evidence](docs/evidence/)
- **Project:** [Releases](https://github.com/DreamLab-AI/stratum/releases) · [Roadmap](docs/design/roadmap.md) · [Security reporting](SECURITY.md) · [Licence (AGPL-3.0-only)](LICENSE) · [VisionFlow estate diagrams](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum)
