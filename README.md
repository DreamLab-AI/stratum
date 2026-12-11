<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum: personal data pods on a shared host." width="100%">
</p>

# Stratum

**One machine. Many people. Everyone keeps their own data.**

Stratum turns a single Linux host into a shared home for applications and AI coding workspaces, where each member holds the keys to their own data. The operator invites people and approves the software. Each member brings a Nostr key, gets a personal [Solid pod](https://solidproject.org/), and decides which applications may read or write which parts of it. The node never holds a member's key.

Written in Rust, with `unsafe` forbidden. Licensed AGPL-3.0-only. In alpha: see [Maturity](#maturity).

## What you get

### Your data, under your key

- **A pod per member.** A gate checks membership on every request, and the pod server enforces access itself.
- **Grants you sign.** An application reads or writes only the folders you granted it, in a change your own client signs. Withdraw the grant and running work stops.
- **A front page in the browser.** Open the node's address, sign in with a NIP-07 extension such as PodKey, and list, upload and download your files, read your profile card and manage your applications. No password, no cookie: every request is signed by the extension. [Guide](docs/web-surface.md)
- **A profile card the public can read.** Each member publishes one JSON-LD card at `profile/card.jsonld`, the only thing the gate serves without a signature, and only while the card names its owner and nobody else.
- **Your pod from other sites.** A website the operator lists can make the same signed requests from the browser, so a forum or an application elsewhere can use a member's pod without holding their key.

### Applications that cannot wander

- **Isolated jobs.** Approved container images run on a separate rootless Docker daemon with no network. Each installation gets its own key, held by the node's signer.
- **One way out.** A job reaches a pod only through a socket opened for that run, and only the pod of the member who installed it.
- **On your schedule.** Run an application on a calendar you choose, written as a cron line, in UTC or in an IANA time zone (`--tz Europe/London`; not yet run on a host). After downtime a run is made up once, not in a burst, and an application that must never run late can say so. [Guide](docs/scheduled-jobs.md)
- **Secrets that stay out of the image.** A member gives an application a secret with `stratum app secret set`. The node's signer holds it on its own volume and releases it once per run to the job over its lease socket: never in the environment or the image, and never in the audit log. A restore onto a fresh node leaves secrets marked `missing` rather than guessing. [Guide](docs/scheduled-jobs.md#secrets)
- **Egress you approve, name by name.** Off by default. A job reaches an external destination only when four things hold: the manifest declares it, the administrator approves it for that application, the node's switch is on, and the member consents to the exact terms by hash. A separate service makes the connection. It refuses private, loopback, link-local, metadata and translated address forms, including a listed name that answers with one, and counts bytes per run and per day; an external tunnel must open with a TLS hello naming the destination. A LAN class, for named devices inside ranges the operator writes, is also off by default, has never been run on a host, and has firewall rules documented for rootful Docker only. [Guide](docs/scheduled-jobs.md#approved-egress)
- **A fair share.** One run per installation at a time and a cap on each member's concurrent jobs, so nobody's work crowds out anyone else's.

### AI coding workspaces

- **A private, persistent workspace.** `stratum attach` opens your own `tmux` session in your own container: read-only root, no network interface, your files on a fixed-size slot.
- **Four harnesses, ready to use.** `claude`, `codex`, `agy` and `opencode` in a default tab layout, with logins that persist. [Workspace defaults](docs/workspace-defaults.md)
- **One profile, every harness.** A single TOML document declares the MCP servers, hooks, settings and instructions a workspace gets, and is written into each harness on attach.
- **Tools without the secrets.** The MCP hub runs servers on the host and serves them over Unix sockets, so credentials never enter a workspace. No shipped registry entry names a host outside the node.
- **Models on a budget.** The model gateway keeps API keys on the host, gives each member their own routes, asks consent for remote ones and meters tokens or cost per member.
- **Your projects, mounted.** The operator can mount named host directories into one member's workspace, read-only or read-write, and a mount that is withdrawn is gone at the next start. [Guide](docs/project-mounts.md)
- **Memory of your own.** A per-member memory server with its own database, plus governed access to an operator's shared memory.
- **Named hosts only.** Outbound traffic goes through an allowlisting HTTPS proxy that refuses private and loopback addresses.
- **A floor the operator sets.** One read-only instruction file reaches every workspace, and a session that declines a task has its words kept verbatim for the member.

### Nodes that talk to each other

- **Federation.** Nodes exchange gift-wrapped Nostr messages through a TLS 1.3 relay with hybrid post-quantum key exchange. A node accepts messages only from peers its administrator introduced, stores each once, and can withdraw trust with an audit record.
- **Memory shared on your terms.** Grant one person on a trusted peer node read access to named parts of your memory, with an expiry you set. Their signed request is checked against your grant and answered once. [Guide](docs/memory-grants.md)

### Operations you can account for

- **Encrypted backups.** Store, configuration and pods are encrypted with `age`; signer keys go only to post-quantum hybrid recipients. Restore runs offline and is verified before the node starts.
- **A hash-chained audit trail** of every administrative change. Secret releases and egress use (bytes and refusals per run and destination) are recorded as well, never a value or any content.
- **Signed exports you can check offline.** The `stratum-rvf` sidecar (a separate Cargo workspace, off by default) seals records into a signed RVF store with a separate pin record and refuses a changed, truncated, rolled-back or re-signed copy; it can also serve both over a local MCP socket. No node or network needed. [Guide](docs/rvf-exports.md)
- **Suspension that takes effect at once.** Suspending a member stops their jobs and closes their sessions.
- **Stewards who can invite.** Members the administrator names may invite new keys while the node has room, and hold no other power. [Guide](deploy/README.md#naming-a-steward)
- **One gateway and one hub per node.** A second copy refuses to start instead of taking over the first one's sockets, and a workspace whose mount source is missing is refused with a plain message.
- **Several nodes on one host.** Each node has one instance file, and `stratum-instance` refuses to start two that would share a port, project name or directory. [Guide](deploy/host/README.md#several-nodes-on-one-host-stratum-instance)

## How it works

<p align="center"><img src="assets/how-a-grant-works.svg" alt="Diagram: the member's device signs a change to a folder's ACL in their pod. A job container with no network sends each request over a lease socket to the pod proxy, which checks the lease secret and asks the signer to sign with the installation's key. The gate admits that key only on its owner's pod and never on an ACL path, and the pod server enforces the grant. The job also asks that socket for its secrets and, only where approved, has one more socket to named destinations. On withdrawal the node revokes the lease and stops the job, and the member's client removes the ACL entry." width="800"></p>

**A grant.** The operator approves an application's image. When a member installs it, the node mints a key for that installation, held only by the signer. The member's client shows the exact change to the pod's access rules and signs it. Each run is a job with no network, whose only route to the pod is a socket opened for that run. Withdrawal takes effect on the node at once.

<p align="center"><img src="assets/workspace-anatomy.svg" alt="Diagram: a workspace container with no network runs claude, codex, agy and opencode. The profile projector writes each harness's configuration on attach and keeps a ledger. Bridges connect to five Unix sockets in the container wall, which lead to the host's egress proxy, sidecar relay, MCP hub, member memory server and model gateway. The hub holds server credentials and serves shared memory through its one governed writer. Below it, a job container has no network, a read-only lease directory through which it asks for its secrets and, only where approved, a read-only egress socket to named destinations; it never gets the gateway socket, member skills, project mounts or the floor file." width="800"></p>

**A workspace.** The container has no network interface. Bridges inside it turn loopback ports into connections on Unix sockets mounted from the host, and those sockets are the only way out: to the egress proxy, the node's own services, the MCP hub, the member's memory server and the member's model gateway socket. The operator can also bind listed project directories into the workspace and set a read-only floor instruction file. A job gets none of these: only its lease directory, which carries its secrets, and, where the administrator has approved destinations, an egress socket of its own.

<p align="center"><img src="assets/federation.svg" alt="Diagram: node A's outbox holds a message until the relay acknowledges it. Node A's signer seals and gift-wraps it, the TLS relay carries it, node B's signer opens the wrap, and node B accepts it only from a trusted peer, keeping one inbox row per sender, recipient and rumor ID, so a replay adds nothing." width="800"></p>

**Federation.** Each administrator signs an introduction naming the other node, the directions and the message kinds. Messages are NIP-59 gift wraps that only the recipient can open. The signer does all wrapping and unwrapping, so the controller never holds a private key.

## Who you trust

Members control their pod permissions and can export their data. The operator can suspend a member, back up the node and restore it, and every such change is audited.

The operator has root on the host and can read data stored there. Members who need confidentiality from the operator should encrypt that data on their own devices. Backups hold every pod; workspaces are scratch storage and are left out.

Five limits of the current release are worth knowing:

- The MCP hub is shared by the whole node and suits a node with one operator. It authenticates callers by socket owner and file mode.
- A job granted a member's workspace slot can read harness logins stored in it, unless the operator keeps them outside the slot (`--workspace-auth-root`).
- Federation payloads are encrypted on a classical curve inside the hybrid TLS link, so federation is designed to carry no secrets or private member content.
- The operator can read every application secret, since they hold root. A compromised controller cannot read a stored secret, but it can plant or replace one and can have one released to a job it chooses. An application given a secret can send it anywhere it can reach, so rotate the credential if you doubt the application. [Details](docs/scheduled-jobs.md#secrets)
- Egress limits the names a job can ask for, not what answers to them, and a job that can reach a destination can send it anything it can read, secrets included. A compromised controller can allow any destination for a run. The operator sees the metadata of the traffic. [Details](docs/scheduled-jobs.md#approved-egress)

## Maturity

Stratum is alpha software. The core has passed acceptance runs on real hosts, with the records in this repository: install, membership and pods, isolated jobs and grants, workspace slots, interactive workspaces, backup and restore, and federation between two nodes. Memory grants between nodes and calendar schedules have been run on real hosts with a few cases outstanding. A second node run at `0.1.0-alpha.17` exercised the memory server, the egress proxy, the model gateway (against a stand-in model, with no harness) and parts of the profile, skills and recorder. Its two failures, a second gateway taking over the first one's sockets and a refusal that gave no reason, were fixed and passed when run again at `0.1.0-alpha.18`. That run also put secrets and approved egress for jobs (released in `0.1.0-alpha.18`) to work on a real host: a job read its secret once over its lease socket, and a job fetched a listed external page through the egress service, which refused unlisted names and names that resolve to private addresses. It was one host with rootless Docker, a test member and a stand-in model. The secrets restore was tried in a scratch project and the egress bridge's permissions in part; the DNS rebinding case was run against a local resolver only. At `0.1.0-alpha.19` the same kind of host ran the upgrade in place from alpha.18 (the egress volume fix repaired an existing empty root-owned volume without removing it), the egress cases again and the server-name check. Time zones' host case is armed and not yet run, and the LAN class has not been run. A rootful host has not been run, and no node has been run from the images fixed after the alpha.19 tag (the image mount points were mode 0755, not 0700; the fixed `node` and `egress-jobs` images were built and their mount points listed at 0700 on one host). Records: [alpha.18](docs/evidence/step-4f/alpha18-host-run.md), [alpha.19](docs/evidence/step-4f/alpha19-host-run.md). The MCP hub, the web front page, browser origins, stewards and project mounts pass their automated tests and are at different stages of host verification.

The [roadmap](docs/design/roadmap.md) gives the state of every feature, the [contracts](docs/expectations/) say what each must do, and the [evidence](docs/evidence/) holds the host-run records.

## Get started

Stratum runs on a headless Linux host with systemd, cgroup v2 and Docker Compose.

**[Set up a node and run your first application](docs/quick-start.md)**: prepare the host, claim the node, configure backups, invite a member and run the bundled report job.

## Resources

- [Deployment and recovery guide](deploy/README.md) · [Command-line reference](crates/stratum-node-cli/README.md) · [Crate documentation](docs/crates/)
- [Design decisions](docs/design/ADR.md) · [Domain model](docs/design/DDD.md) · [Architecture diagrams](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum)
- [Releases](https://github.com/DreamLab-AI/stratum/tags) · [Security reporting](SECURITY.md) · [Licence](LICENSE)
