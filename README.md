<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum: personal data pods on a shared host." width="100%">
</p>

# Stratum

**One machine. Many people. Everyone keeps their own data.**

Stratum turns a single Linux host into a shared home for applications and AI coding workspaces, where each member holds the keys to their own data. The operator invites people and approves the software. Each member brings a Nostr key, gets a personal [Solid pod](https://solidproject.org/), and decides which applications may read or write which parts of it; the node never holds a member's key.

Written in Rust, with `unsafe` forbidden · Licensed AGPL-3.0-only · Alpha: current pre-release `0.1.0-alpha.28` ([where it stands](#where-it-stands))

## At a glance

<p align="center"><img src="assets/tour/at-a-glance.svg" alt="Map of six capabilities on one Linux host. Your pod: a Solid pod per member, every request signed by the member, a front page and a profile card. Sealed jobs: approved applications with no network, on a schedule, with secrets, and egress only where approved. AI workspaces: claude, codex, agy and opencode, one profile for all four, sockets the only way out. Vault sync: a note folder in your pod, conflicts keep both copies, new in alpha.26. Federation: nodes introduced by their administrators, a post-quantum TLS relay, memory shared under a grant. Operations: a hash-chained audit trail, encrypted backup and restore, upgrades in place. Underneath: the operator invites members, approves software and holds root on the host." width="800"></p>

[Your pod](#your-pod-under-your-key) · [Sealed jobs](#applications-as-sealed-jobs) · [AI workspaces](#ai-coding-workspaces) · [Vault sync](#notes-that-follow-you) · [Federation](#nodes-that-talk-to-each-other) · [Operations](#operations-you-can-account-for) · [Setting up](#setting-up) · [Who you trust](#who-you-trust) · [Maturity](#maturity)

Each section below says how far that part has been shown on a real host. The full list of capabilities is in [Capabilities in full](docs/capabilities.md), and the full host record in the [host status ledger](docs/status.md).

## Your pod, under your key

<p align="center"><img src="assets/tour/pod.svg" alt="Diagram: your computer, using the stratum client and your key file, and your browser, using a NIP-07 extension such as PodKey, each send signed requests to the gate. The gate checks membership and the signature on every request and serves the front page at the node's address. It passes requests to your pod, where the Solid pod server enforces access itself; example folders are notes, reports, vault and profile, which holds card.jsonld. Anyone, with no key, reaches the gate unsigned, and the gate answers unsigned only for the profile card, and only while it names its owner and nobody else. Below: grants you sign. An application reads or writes only the folders you granted it; withdraw it, and running work stops." width="800"></p>

Every member gets a Solid pod behind a gate that checks membership on every request. Your own client or browser extension signs each request, so the node never needs your key.

- **Grants you sign.** An application reads or writes only the folders you granted it, in a change your own client signs. Withdraw the grant and running work stops.
- **A front page in the browser.** Sign in with a NIP-07 extension such as PodKey to list, upload and download files, read your profile card and manage your applications. No password, no cookie. [Guide](docs/web-surface.md)
- **A public profile card** at `profile/card.jsonld`, the only thing served without a signature, and only while it names its owner and nobody else.
- **Your pod from other sites** the operator lists, by the same signed requests from the browser.

**Shown on a host:** yes for install, membership and pods; the front page only in part, run once in Chrome with a test signing provider and not the PodKey extension; browser origins for other sites in part. [Ledger](docs/status.md#maturity)

## Applications as sealed jobs

<p align="center"><img src="assets/tour/sealed-job.svg" alt="Diagram: a schedule, such as the cron line 30 6 * * * in UTC or with --tz Europe/London, starts a job container: approved image only, its own rootless Docker daemon, no network interface, read-only root, one run at a time. Its lease socket leads to the pod proxy, which checks the run's lease and has the request signed by the signer, which holds the installation key and the job's secrets and releases a secret once per run. Through the gate, the request reaches the member's pod: the installer's pod only, granted folders only. Only if approved, an egress socket leads to a separate egress service that connects to destinations, exact names and ports from the manifest, and counts bytes. Egress is off by default and opens only when four agree: the manifest declares it, the administrator approves it, the node's switch is on, and the member consents to the terms by hash. The service refuses private, loopback, link-local and metadata addresses; a LAN class is separate and also off." width="800"></p>

The operator approves an application's image; a member installs it and decides when it runs. Each run is a job with no network, whose only way out is a socket opened for that run.

- **On your schedule.** A cron line in UTC or an IANA time zone (`--tz Europe/London`). After downtime one run is made up, not a burst. [Guide](docs/scheduled-jobs.md)
- **Secrets that stay out of the image.** Set with `stratum app secret set`, held by the node's signer, released once per run over the lease socket, never written to the audit log. [Secrets](docs/scheduled-jobs.md#secrets)
- **Egress you approve, name by name.** Off by default; four conditions must all hold, and a separate service makes the connection. [Approved egress](docs/scheduled-jobs.md#approved-egress)
- **A fair share.** One run per installation at a time, and a cap on each member's concurrent jobs.

**Shown on a host:** in part. Schedules, secrets and external egress ran on one rootless host; the LAN class ran only in part, and the time-zone host case waits for the clock changes of 2027. [Ledger](docs/status.md#maturity)

## AI coding workspaces

<p align="center"><img src="assets/tour/workspace.svg" alt="Diagram: stratum attach opens your own tmux session in your own container, with a read-only root, no network interface and files on a fixed-size slot. Tabs hold claude, codex, agy and opencode, and logins persist between attaches. One profile, a TOML document of MCP servers, hooks, settings and instructions, is written into each harness on attach; on a host claude, codex and opencode listed its servers, and agy has not yet been shown doing so. The operator can also mount named project directories and set one read-only instruction file for every workspace. The only ways out are five Unix sockets from the host: an egress proxy for HTTPS to named hosts only, the sidecar relay, the MCP hub, where credentials stay on the host, your own memory server, and the model gateway, which keeps keys on the host and meters use." width="800"></p>

`stratum attach` opens your own `tmux` session in your own container, with four coding harnesses ready. The container has no network interface: sockets from the host are its only way out, so credentials stay on the host.

- **Four harnesses, one profile.** `claude`, `codex`, `agy` and `opencode`, with one TOML profile written into each on attach. [Workspace defaults](docs/workspace-defaults.md)
- **Tools without the secrets.** The MCP hub runs servers on the host and serves them over Unix sockets.
- **Models on a budget.** The model gateway keeps API keys on the host, gives each member their own routes and meters use per member.
- **Your projects and your memory.** Named host directories mounted by the operator ([guide](docs/project-mounts.md)), and a memory server of your own.

**Shown on a host:** in part. `agy` has not been shown reading the profile, no request has reached a model provider through the gateway, and no harness has been seen finishing a decline end to end. [Ledger](docs/status.md#maturity)

## Notes that follow you

<p align="center"><img src="assets/tour/vault-sync.svg" alt="Diagram: stratum vault mirrors a note folder into your own pod, and back. Computer A's folder ~/Notes, edited in Obsidian or any editor, is pushed to your pod under vault/main/, which holds manifest.json, the note names, written last, and a blobs folder of files named by SHA-256. Computer B pulls a second copy; sync goes both ways. Every request is signed with your own key, and a reader sees only complete revisions. If both computers changed Plan.md, nothing is overwritten: Plan.md keeps the pod's version and yours is saved beside it as Plan.conflict-3fa9c12e.md, both kept in the folder and in the pod, to merge by hand. The command finishes the rest and exits with status 69 when something needs your attention." width="800"></p>

New in `0.1.0-alpha.26`: `stratum vault` mirrors a folder that a note editor such as Obsidian edits into your own pod, and back, signed with your own key. A second computer can pull it, and two computers can edit the same vault.

- **Complete revisions only.** A push ends by writing one manifest; a push cut off part way leaves the last revision as it was.
- **Nothing overwritten without a copy.** If both sides changed a note, both versions are kept, as the conflict file above.
- **Not for browsing or sharing.** The pod holds content-named files and a manifest, so it cannot be browsed by note name, and one note cannot be shared. [Guide](docs/vault-sync.md)

<details>
<summary>A real run, in a terminal</summary>

<p align="center"><img src="assets/tour/vault-terminal.svg" alt="Terminal, on the node's own host through the gate's loopback address: two folders on one machine stand in for computers A and B. A pushes three notes to revision 1 and B pulls them. Both edit One.md; A's sync keeps a conflict copy, One.conflict-3fa9c12e.md, reaching revision 3 with exit status 69. A rename and a delete in A sync as revision 4, the rename moving no data. B, now behind, tries to push and is refused with precondition_failed and told to run stratum vault pull first, exit status 31." width="800"></p>

Output from a run on a live node, shortened; names changed, and the comment lines added. The run was made on the node's own host through the gate's loopback address, with two folders on one machine in place of two computers.
</details>

**Shown on a host:** once, on one live node as a test member, with two folders on one machine and a handful of notes. Not at scale, not on two machines, and not for exit 70, `repair` or the size limits. [Record](docs/evidence/step-5/alpha26-host-run.md#alpha26-vault)

## Nodes that talk to each other

<p align="center"><img src="assets/tour/nodes.svg" alt="Diagram: node A and node B, introduced by their administrators. On node A you grant one person on node B read access to named memory. That person asks, signing with their own key for your node; the gift-wrapped request crosses a relay using TLS 1.3 with hybrid post-quantum key exchange. Node A checks each request against the grant, then answers once; the gift-wrapped answer returns through the relay and is shown once, then deleted, resting in plaintext until then. What to know: a node accepts messages only from peers its administrator introduced, and can withdraw trust. Payloads are encrypted on a classical curve inside the hybrid TLS link, so federation is designed to carry no secrets. Grant only memory you would share on those terms." width="800"></p>

Nodes exchange gift-wrapped Nostr messages through a TLS 1.3 relay with hybrid post-quantum key exchange, and only with peers their administrators introduced. On top of that, a member can let one person on a trusted node read named parts of their memory.

- **Introductions, not discovery.** A node accepts messages only from introduced peers, stores each once, and can withdraw trust with an audit record.
- **Memory shared on your terms.** Read only, for the namespaces you name, with an expiry you set; each signed request is checked against your grant and answered once. [Guide](docs/memory-grants.md)

**Shown on a host:** yes. Federation between two nodes on a LAN, and memory grants on two hosts; the grant run's memory entries were inserted by SQL, and `memory remote retrieve` was not run. [Ledger](docs/status.md#maturity)

## Operations you can account for

<p align="center"><img src="assets/tour/operations.svg" alt="Diagram in three panels. Hash-chained audit: each row carries the hash of the row before it; every administrative change, and secret releases and egress use too, never a value or any content. Encrypted backups: store, configuration and pods encrypted with age, workspaces left out; signer keys only to post-quantum hybrid recipients; restore runs offline and is verified before the node starts. Upgrade in place: read before, recreate the runner, recreate the node project, read after and compare, on the same volumes; the records compare schema, audit chain and configuration before and after. Below: several nodes on one host, one instance file each, with clashing ports or names refused; and signed RVF exports, checked offline with no node needed, from a separate sidecar that is off by default." width="800"></p>

What the operator does is recorded, can be backed up and restored, and is upgraded in place on the same volumes.

- **A hash-chained audit trail** of every administrative change, including secret releases and egress use, never a value or any content.
- **Encrypted backups** with `age`; restore runs offline and is verified before the node starts. [Back up and restore](deploy/README.md#back-up)
- **Suspension that takes effect at once**, stewards who may invite and nothing more, and a departed member's workspace slot freed by the administrator at once.
- **Several nodes on one host**, one instance file each ([guide](deploy/host/README.md#several-nodes-on-one-host-stratum-instance)), and **signed RVF exports** you can check offline ([guide](docs/rvf-exports.md)).

**Shown on a host:** in part. Four live nodes have been upgraded in place at every release from `0.1.0-alpha.19` through `0.1.0-alpha.27`. A restore into fresh volumes is verified, but a restore into a live node's volumes has not been run, and no run on rootful Docker is recorded. **For `0.1.0-alpha.27`, the upgrade of four nodes and the administrator listener bound to one address have been run on a host; `stratum-deploy`, `stratum-host.sh node-daemon`, the controller's refusals and a rollback have not.** **Nothing new in `0.1.0-alpha.28` has been run on a host yet.** [Ledger](docs/status.md#maturity)

## Setting up

<p align="center"><img src="assets/setup/02-claim.svg" alt="Terminal: the five services up, the node reporting unconfigured, then stratum setup showing the configuration change and the claim body, asking for confirmation and binding the administrator." width="800"></p>

A node runs on a headless Linux host with systemd, cgroup v2 and Docker Compose. The [quick start](docs/quick-start.md) prepares the host, claims the node, configures backups, invites a member and runs the bundled report job; the terminal above is from its recorded run, on an early release.

- **Guided setup.** `stratum guide` lets a model in a harness you already use propose configuration, while checking and applying stay with `stratum` and with you. Run on a host in part, with proposals written by hand. [Guide](docs/guided-setup.md)
- **A setup page** on loopback describes every field and prints the commands to run; it never handles a key. [Quick start](docs/quick-start.md)
- **`stratum-deploy` is not a way to deploy yet.** This unpublished guided-deployment crate has never been run on a host, stops after the image build and cannot deploy a small host. Use the quick start. [Details](deploy/README.md#what-has-not-been-run-on-a-host-alpha26)

## How it works

<p align="center"><img src="assets/how-a-grant-works.svg" alt="Diagram: the member's device signs a change to a folder's ACL in their pod. A job container with no network sends each request over a lease socket to the pod proxy, which checks the lease secret and asks the signer to sign with the installation's key. The gate admits that key only on its owner's pod and never on an ACL path, and the pod server enforces the grant. The job also asks that socket for its secrets and, only where approved, has one more socket to named destinations. On withdrawal the node revokes the lease and stops the job, and the member's client removes the ACL entry." width="800"></p>

**A grant.** When a member installs an approved application, the node mints a key for that installation, held only by the signer. The member's client shows the exact change to the pod's access rules and signs it. Each run reaches the pod only through a socket opened for that run, and withdrawal takes effect on the node at once.

<p align="center"><img src="assets/workspace-anatomy.svg" alt="Diagram: a workspace container with no network runs claude, codex, agy and opencode. The profile projector writes each harness's configuration on attach and keeps a ledger. Bridges connect to five Unix sockets in the container wall, which lead to the host's egress proxy, sidecar relay, MCP hub, member memory server and model gateway. The hub holds server credentials and serves shared memory through its one governed writer. Below it, a job container has no network, a read-only lease directory through which it asks for its secrets and, only where approved, a read-only egress socket to named destinations; it never gets the gateway socket, member skills, project mounts or the floor file." width="800"></p>

**A workspace.** Bridges inside the container turn loopback ports into connections on Unix sockets mounted from the host: to the egress proxy, the node's own services, the MCP hub, the member's memory server and their model gateway. A job gets none of these: only its lease directory, which carries its secrets, and, where approved, an egress socket of its own.

<p align="center"><img src="assets/federation.svg" alt="Diagram: node A's outbox holds a message until the relay acknowledges it. Node A's signer seals and gift-wraps it, the TLS relay carries it, node B's signer opens the wrap, and node B accepts it only from a trusted peer, keeping one inbox row per sender, recipient and rumor ID, so a replay adds nothing. The same path carries memory-grant requests and answers, and the granting node checks each request." width="800"></p>

**Federation.** Each administrator signs an introduction naming the other node, the directions and the message kinds. Messages are NIP-59 gift wraps that only the recipient can open, and the signer does all wrapping and unwrapping, so the controller never holds a private key.

## Who you trust

Members control their pod permissions and can export their data. The operator can suspend a member, back up the node and restore it, and every such change is audited.

The operator has root on the host and can read data stored there. Members who need confidentiality from the operator should encrypt that data on their own devices. Backups hold every pod; workspaces are scratch storage and are left out.

Five limits of the current release are worth knowing:

- The MCP hub is shared by the whole node and suits a node with one operator. It authenticates callers by socket owner and file mode.
- A job granted a member's workspace slot can read harness logins stored in it, unless the operator keeps them outside the slot (`--workspace-auth-root`).
- Federation payloads are encrypted on a classical curve inside the hybrid TLS link, so federation is designed to carry no secrets. The answers to a memory grant travel this way, and rest in plaintext on the asking node until read, so grant only memory you would share on those terms. [Details](docs/memory-grants.md)
- The operator can read every application secret, since they hold root. A compromised controller cannot read a stored secret, but it can plant or replace one and can have one released to a job it chooses. An application given a secret can send it anywhere it can reach, so rotate the credential if you doubt the application. [Details](docs/scheduled-jobs.md#secrets)
- Egress limits the names a job can ask for, not what answers to them, and a job that can reach a destination can send it anything it can read, secrets included. A compromised controller can allow any destination for a run. The operator sees the metadata of the traffic. [Details](docs/scheduled-jobs.md#approved-egress)

## Where it stands

`0.1.0-alpha.28` is the current pre-release, on [GitHub](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.28), with its client and library crates (`stratum-node-core`, `stratum-node-config`, `stratum-node-cli`) on crates.io at the same version.

- **Upgraded in place, release after release.** Four live nodes have been upgraded in place eight times, release by release from `0.1.0-alpha.19` through `0.1.0-alpha.27`, and none was rolled back. At every upgrade the records show the schema at 10 and no break in the audit chain's continuity (a check of continuity, not a re-hash); the public configuration hash was the same wherever it was recorded (on all four nodes at six of the upgrades, on one node at alpha.23, and not at alpha.24). [Latest record](docs/evidence/step-5/alpha27-host-run.md)
- **Reviewed from outside.** Three outside model families reviewed the source, and every finding was checked against the code before it was accepted; none of the reviewers built or ran anything. [Review record](docs/review/2026-12-external-review.md)
- **Shown on a host for `0.1.0-alpha.27`:** the upgrade of all four nodes, and the administrator listener bound to one address, so that a request from the pod server's network namespace no longer connects, read before and after on each ([record](docs/evidence/step-5/alpha27-host-run.md#alpha27-listener)). Only the node images were rebuilt, so `stratum-host.sh check` would report the relay as differing (not run).
- **Not shown on a host yet:** anything new in `0.1.0-alpha.28` (the schema 10 to 11 migration of a real store, the limits read-back of an existing workspace worker, the runner's end-of-stream reason, `stratum connect`, `stratum-deploy check-node` and `stratum tui` (including its splash in a real terminal) on a host or over a real `ssh`; [what is not run](deploy/README.md#what-has-not-been-run-on-a-host-alpha28)); in `0.1.0-alpha.27`, the controller's refusals for `--listen HOST:PORT`, `STRATUM_ALLOW_ADMIN_LISTEN`, the base layout without the federation overlay, a rollback, `stratum-host.sh node-daemon` and stage S3 of `stratum-deploy` ([what is and is not run](deploy/README.md#what-has-been-run-on-a-host-alpha27-and-what-has-not)); also not shown: a run on rootful Docker, any node on arm64, a request through the model gateway to a model provider, `agy` reading the profile, a harness finishing a decline end to end, the time-zone case (it waits for the clock changes of 2027), a restore into a live node's volumes, `stratum vault` at scale or on two machines, and `stratum-deploy` at all.

The release-by-release detail, with every run and every gap, is in the [host status ledger](docs/status.md).

## Maturity

Stratum is alpha software. Each part has automated tests; this table says how far each has been run on a real host. The [full table](docs/status.md#maturity) gives every case and record.

| Area | On a host | The main caveat | Record |
|---|---|---|---|
| Install, membership, pods, public origin | Verified | One origin case shown through a forwarder, not the tunnel | [Step 2](docs/evidence/step-2/host-trial.md) |
| Suspension, departure, jobs, grants, slots | Verified | | [Step 3](docs/evidence/step-3/host-trial.md) |
| Federation and memory grants | Verified | Grant entries inserted by SQL; remote retrieve not run | [Two hosts](docs/evidence/step-4/step-4e-two-host-run.md) |
| Interactive workspaces | Verified | | [Workspaces](docs/evidence/step-4/step-4b-slice1-host-trial.md) |
| Schedules, secrets, external egress | In part | One rootless host; time zones wait for 2027 | [alpha.19](docs/evidence/step-4f/alpha19-host-run.md) |
| Workspace profile, hub, model gateway | In part | `agy` not shown; no model provider reached | [alpha.20](docs/evidence/step-4f/alpha20-host-run.md) |
| Web front page, profile card | In part | Front page run once, with a test signing provider, not PodKey | [Front page](docs/evidence/web-surface/host-run.md) |
| Backup and restore | In part | Not restored into a live node's volumes | [alpha.25](docs/evidence/step-5/alpha25-host-run.md) |
| Vault sync | Once | One node, two folders, a handful of notes | [alpha.26](docs/evidence/step-5/alpha26-host-run.md#alpha26-vault) |
| Guided setup; `stratum-deploy` | In part; not run | Proposals written by hand; `stratum-deploy` never on a host | [Guided setup](docs/evidence/guided-setup/host-run.md) |

The [roadmap](docs/design/roadmap.md) gives the state of every feature, the [contracts](docs/expectations/) say what each must do, and the [evidence](docs/evidence/) holds the host-run records.

## Get started

Stratum runs on a headless Linux host with systemd, cgroup v2 and Docker Compose.

**[Set up a node and run your first application](docs/quick-start.md)**: prepare the host, claim the node, configure backups, invite a member and run the bundled report job.

## Resources

- [Deployment and recovery guide](deploy/README.md) · [Command-line reference](crates/stratum-node-cli/README.md) · [Crate documentation](docs/crates/)
- [Capabilities in full](docs/capabilities.md) · [Host status ledger](docs/status.md)
- [Design decisions](docs/design/ADR.md) · [Domain model](docs/design/DDD.md) · [Architecture diagrams](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum)
- [Releases](https://github.com/DreamLab-AI/stratum/tags) · [Security reporting](SECURITY.md) · [Licence](LICENSE)
