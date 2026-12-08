<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum, personal data pods on a shared host. Pre-release 0.1.0-alpha.11, loopback and LAN only. Verified on a host: steps 0 to 4a and step 4b slice 1. Built and awaiting its host run: the workspace profile and the MCP hub. Planned: the model gateway, the public origin and step 5." width="100%">
</p>

Stratum lets a group run applications and interactive coding workspaces on one machine while each member controls access to their own data. The operator invites members and approves the software the node can run. Each member brings a Nostr key, gets a personal [Solid pod](https://solidproject.org/), and decides which applications may read or write which parts of it. Stratum is written in Rust and is in alpha: it runs on loopback, and nodes talk to each other only over a private local area network (LAN).

## What you get

Every feature carries one of three states. **Verified** means it passed an acceptance run on a real host, and the run's record is linked. **Built** means it is in `0.1.0-alpha.10` and passes its automated tests, but no host-run record is in this repository: either the host run is still to come, or the roadmap reports one whose record is not here, and the cell says which. **Planned** means it is on the roadmap and not built.

| Feature | What it does | State |
|---|---|---|
| Pods and grants | Each member gets a pod behind a gate that checks membership on every request. Access is granted by the member's own client, which signs a change to the pod's access-control list (ACL). The node never holds a member's key. | Verified: [step 2](docs/evidence/step-2/host-trial.md), [step 3a](docs/evidence/step-3/host-trial.md) |
| Isolated jobs | Approved container images run on a separate rootless Docker daemon, with no network. Each installation gets its own key, held by the node's signer. Withdrawing a grant or suspending a member stops running work. | Verified: [step 3b-2](docs/evidence/step-3/step-3b2-host-trial.md) |
| Workspace slots | A fixed-size disk area per member, mounted at `/workspace` for jobs and workspaces. A slot is quarantined after a restore and can be wiped. | Verified: [step 3b-3](docs/evidence/step-3/step-3b3-host-trial.md) |
| Interactive workspaces | `stratum attach` opens a persistent, private `tmux` session in the member's own container, which has a read-only root and no network interface. Another member is refused; suspension closes the session at once. | Verified: [step 4b slice 1](docs/evidence/step-4/step-4b-slice1-host-trial.md) |
| Coding harnesses | The workspace image carries `claude`, `codex`, `agy` and `opencode` in a default 8-tab layout, with logins that persist. [Workspace defaults](docs/workspace-defaults.md) | Built. The roadmap reports a host run; its record is not in this repository |
| Workspace profile | One TOML document declares the MCP (Model Context Protocol) servers, hooks, settings and instructions a workspace gets. On every attach a projector writes them into each harness and records what it wrote in a ledger, so it removes only its own entries. | Built: [contract](docs/expectations/step-4b-profile.md) |
| Workspace floor file | The operator can set one instruction file that the runner mounts read-only into every workspace, never into a job. It sits at Claude Code's managed-policy path, so every Claude Code session and subagent loads it, and at a neutral path that other harnesses' instructions can point to. A member cannot change or unmount it. | Built: [runner](docs/crates/stratum-runner.md), [deploy step 7](deploy/README.md) |
| Decline recorder | When a Claude Code session or subagent ends on a report that begins `DECLINED:` or `FLOOR:`, `stratum-floor` keeps the words verbatim in the member's own storage and memory, and shows them at the member's next prompt. A failed store is reported and retried, never dropped. The other harnesses are not covered. | Built, not run on a host: [recorder](docs/crates/stratum-floor.md), [contract](docs/expectations/step-4b-profile.md) |
| Declared tabs | The tabs a workspace opens are a declaration that `stratum-sessions` applies on attach. A member reorders, disables and adds tabs in a file of their own, and an apply never closes a tab or restarts a running command. | Built, not run on a host: [tabs](docs/crates/stratum-sessions.md), [contract](docs/expectations/step-4b-sessions.md) |
| MCP hub | `stratum-hub` runs MCP servers on the host and serves them to workspaces over Unix sockets. Their credentials stay in root-only files on the host. | Built: [contract](docs/expectations/step-4b-profile.md) |
| Model gateway | `stratum-gateway` holds the API keys of the node's model routes on the host and gives each member a socket of their own. A member may use only the routes granted to them, a remote route needs their recorded consent, and per-member budgets in tokens or cost are checked before a request is sent and metered from what the upstream reports. A job gets no socket. | Built, not run on a host, and tested only against stand-in upstreams: [gateway](docs/crates/stratum-gateway.md), [contract](docs/expectations/step-4c-gateway.md) |
| Memory | Each member can have a memory server (`stratum-memory`) with a database of their own. An operator's existing shared memory is reached through the hub, and its own governed server stays the only writer. | Built. Shared memory awaits its host run. For the per-member server the roadmap reports a host run; its record is not in this repository |
| Egress | An allowlisting HTTPS proxy, reached over a Unix socket, lets harnesses reach named hosts. It refuses private and loopback addresses. | Built. The roadmap reports a host run; its record is not in this repository |
| Federation | Two nodes on a LAN exchange gift-wrapped Nostr events through a Transport Layer Security (TLS) 1.3 relay, with outbox retries, inbox de-duplication and audited trust withdrawal. | Verified: [step 4a](docs/evidence/step-4/step-4a-lan-federation-trial.md) |
| Memory grants | A member grants one key on a trusted peer node read access to named namespaces of their memory. The grantee's own signed request travels over federation; the granting node checks it against the grant and reads through a read-only socket on the member's memory server; one answer comes back and is shown once. The two message kinds are provisional. [Guide](docs/memory-grants.md) | Built, not run on two hosts: [contract](docs/expectations/step-4e.md) |
| Backup and audit | Backups of the store, configuration and pods are encrypted with `age`; the signer's keys go only to post-quantum hybrid recipients. Administrative changes leave a hash-chained audit trail. Restore runs offline and is verified before the node starts. | Verified: [step 3](docs/evidence/step-3/host-trial.md) |
| Web front page | The gate serves one page at the node's own address, where a member with a NIP-07 browser extension (PodKey) lists, uploads and downloads pod files, reads their profile card and sees their applications. The key stays in the extension, each request is signed, and the page sets no cookie. [Guide](docs/web-surface.md) · [`stratum-web`](docs/crates/stratum-web.md) · [`stratum-web-core`](docs/crates/stratum-web-core.md) | Built: [contract](docs/expectations/web-surface.md). Run once in a browser with a test signing provider, not yet with the PodKey extension: [host run](docs/evidence/web-surface/host-run.md) |

## How it works

### A grant, from consent to withdrawal

<p align="center"><img src="assets/how-a-grant-works.svg" alt="Diagram: the member's device signs a change to a folder's ACL in their pod. A job container with no network sends each request over a lease socket to the pod proxy, which checks the lease secret and asks the signer to sign with the installation's key. The gate admits that key only on its owner's pod and never on an ACL path, and the pod server enforces the grant. On withdrawal the node revokes the lease and stops the job, and the member's client removes the ACL entry." width="800"></p>

Take the report application that ships with Stratum. The operator approves its container image. When a member installs it, the node mints a key for that installation, held only by the signer. The member's client shows the exact change it will make to the pod's access rules, and signs a grant that lets the application read the input folder and write to the reports folder.

Each run starts a job on the separate tenant daemon. The job's only route to the pod is a socket opened for that run. Behind it, the pod proxy checks the run's lease secret and asks the signer to sign each request with the installation's key. The gate admits that key only on its owner's pod. The pod server enforces the grant itself: the node cannot read a member's grants. Withdrawal takes effect on the node at once and in the pod when the member's client removes the entry.

### Inside a workspace

<p align="center"><img src="assets/workspace-anatomy.svg" alt="Diagram: a workspace container with no network runs claude, codex, agy and opencode. The profile projector writes each harness's configuration on attach and keeps a ledger. Bridges connect to four Unix sockets in the container wall, which lead to the host's egress proxy, sidecar relay, MCP hub and member memory server. The hub holds server credentials and serves shared memory through its one governed writer." width="800"></p>

A workspace is a container with a read-only root, no capabilities and no network interface. The member's files live on their workspace slot. Bridges inside the container turn loopback ports and stdio into connections on Unix sockets, which are mounted from the host and are the only way out. Behind the sockets sit the egress proxy, a relay to the node's own services, the MCP hub and the member's memory server. Harness logins persist in the slot, or outside it when the operator sets a separate credentials directory. [Workspace defaults](docs/workspace-defaults.md) · [hub](docs/crates/stratum-hub.md) · [projector](docs/crates/stratum-skills.md) · [memory](docs/crates/stratum-memory.md)

### Federation

<p align="center"><img src="assets/federation.svg" alt="Diagram: node A's outbox holds a message until the relay acknowledges it. Node A's signer seals and gift-wraps it, the TLS relay on the LAN carries it, node B's signer opens the wrap, and node B accepts it only from a trusted peer, keeping one inbox row per sender, recipient and rumor ID, so a replay adds nothing." width="800"></p>

Each administrator first signs a peer introduction (`stratum federation peer add`) naming the other node, the directions and the message kinds. Messages are NIP-59 gift wraps (a NIP is a Nostr Implementation Possibility, the protocol's numbered specifications). Only the recipient can open one and see the true sender. The signer does all the wrapping and unwrapping, so the controller never holds a private key. The receiving node accepts a message only from a trusted peer and stores it once, however often it is replayed. The relay link uses TLS 1.3 with hybrid post-quantum key exchange (`X25519MLKEM768`). Administrator APIs and member gates stay on loopback.

## Who you trust

Members control their pod permissions and can export their data. The operator can suspend a member, back up the node and restore it. Administrative changes leave a hash-chained audit trail.

The operator also has root on the host and can read data stored there. Members who need confidentiality from the operator must encrypt that data on their own devices. Backups hold every pod. Workspaces are scratch storage and are left out of backups.

Some limits of this release:

- The `0.1.0-alpha.9` hub is shared by the whole node and meant for a node with one operator. It authenticates callers only by socket owner and file mode. A hub per member waits for the package contract.
- A job granted a member's workspace slot can read harness logins stored in it, unless the operator keeps them outside the slot (`--workspace-auth-root`).
- Federation payloads are encrypted with NIP-44 on a classical curve inside the hybrid TLS link, so they are designed to carry no secrets or private member content.

[Deployment and recovery guide](deploy/README.md) · [Design decisions](docs/design/ADR.md)

## Quick start

Stratum runs on a headless Linux host over SSH. The host needs systemd, cgroup v2 and Docker Compose, with separate rootless daemons for the node and its jobs. The administrator and member endpoints bind to loopback.

**[Set up a node and run your first application](docs/quick-start.md)** walks through preparing the host, claiming the node, configuring backups, inviting a member and running the report job. For workspace slots on btrfs, use the host installer from commit `94ce9b6` or later.

## Status and roadmap

<p align="center"><img src="assets/roadmap-strata.svg" alt="Roadmap as layers, oldest at the bottom. Verified on a host: steps 0 and 1, 2, 3a, 3b, 4a and 4b slice 1. Built and awaiting a host run: in 0.1.0-alpha.9, step 4b slice 2 (workspace profile, MCP hub, shared-memory rule); in 0.1.0-alpha.10, the rest of step 4b, the step 4c model gateway, skills added at run time and multi-repo workspaces. Planned: the public origin, steps 4d to 4f, service nodes and governed corpus packages, and step 5." width="800"></p>

| State | What |
|---|---|
| Verified on a host | Fresh install, membership and pods, suspension and departure, isolated jobs and grants, workspace slots, LAN federation, interactive workspaces |
| Built, awaiting host run | Workspace profile with its ownership ledger, `stratum-hub`, the shared-memory single-writer rule, the workspace floor file, the decline recorder, the declared workspace tabs (`stratum-sessions`), the model gateway with per-member budgets (`stratum-gateway`, tested only against stand-in upstreams), skills added at run time (a member skill store with a size limit)., meta as an opt-in profile feature (image stage never built). Everything after the workspace floor file in this row arrived in `0.1.0-alpha.10` |
| Planned | Public origin, service nodes and governed corpus packages, memory access from a peer, scheduled jobs with egress, knowledge sync and full restore |

[Full roadmap](docs/design/roadmap.md)

## Project resources

- [Architecture diagrams in VisionFlow](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum), [design decisions](docs/design/ADR.md) and [domain model](docs/design/DDD.md)
- [Command-line reference](crates/stratum-node-cli/README.md), [crate documentation](docs/crates/) and [releases](https://github.com/DreamLab-AI/stratum/tags)
- [Private security reporting](SECURITY.md) and [AGPL-3.0-only licence](LICENSE)
