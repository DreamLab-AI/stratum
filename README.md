<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum: personal data pods on a shared host." width="100%">
</p>

# Stratum

**One machine. Many people. Everyone keeps their own data.**

Stratum turns a single Linux host into a shared home for applications and AI coding workspaces, where each member holds the keys to their own data. The operator invites people and approves the software. Each member brings a Nostr key, gets a personal [Solid pod](https://solidproject.org/), and decides which applications may read or write which parts of it. The node never holds a member's key.

Written in Rust, with `unsafe` forbidden. Licensed AGPL-3.0-only. In alpha: see [Where it stands](#where-it-stands) and [Maturity](#maturity). The current pre-release is `0.1.0-alpha.22`.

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
- **On your schedule.** Run an application on a calendar you choose, written as a cron line, in UTC or in an IANA time zone (`--tz Europe/London`; the host case waits for the real clock changes of 2027). After downtime a run is made up once, not in a burst, and an application that must never run late can say so. [Guide](docs/scheduled-jobs.md)
- **Secrets that stay out of the image.** A member gives an application a secret with `stratum app secret set`. The node's signer holds it on its own volume and releases it once per run to the job over its lease socket: never in the environment or the image, and never in the audit log. A restore onto a fresh node leaves secrets marked `missing` rather than guessing. [Guide](docs/scheduled-jobs.md#secrets)
- **Egress you approve, name by name.** Off by default. A job reaches an external destination only when four things hold: the manifest declares it, the administrator approves it for that application, the node's switch is on, and the member consents to the exact terms by hash. A separate service makes the connection. It refuses private, loopback, link-local, metadata and translated address forms, and, from `0.1.0-alpha.21`, the node host's own addresses when the host-address list is set (`stratum-instance` sets it at start), including a listed name that answers with one, and counts bytes per run and per day; an external tunnel must open with a TLS hello naming the destination. A LAN class, for named devices inside ranges the operator writes, is also off by default, has run on a host only in part (SJ170 passed at alpha.20; SJ171 inconclusive), and has firewall rules documented for rootful Docker only. [Guide](docs/scheduled-jobs.md#approved-egress)
- **A fair share.** One run per installation at a time and a cap on each member's concurrent jobs, so nobody's work crowds out anyone else's.

### AI coding workspaces

- **A private, persistent workspace.** `stratum attach` opens your own `tmux` session in your own container: read-only root, no network interface, your files on a fixed-size slot.
- **Four harnesses, ready to use.** `claude`, `codex`, `agy` and `opencode` in a default tab layout, with logins that persist. [Workspace defaults](docs/workspace-defaults.md)
- **One profile, every harness.** A single TOML document declares the MCP servers, hooks, settings and instructions a workspace gets, and is written into each harness on attach.
- **Tools without the secrets.** The MCP hub runs servers on the host and serves them over Unix sockets, so credentials never enter a workspace. No shipped registry entry names a host outside the node.
- **Models on a budget.** The model gateway keeps API keys on the host, gives each member their own routes, asks consent for remote ones and meters tokens or cost per member.
- **Slots you can release.** The administrator can free a departed member's workspace slot at once with `stratum member release-workspace`, instead of waiting for the grace period to end. The slot's files are wiped, one audit record is written, and the member's pod data is left alone. Added in `0.1.0-alpha.21`.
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

<p align="center"><img src="assets/federation.svg" alt="Diagram: node A's outbox holds a message until the relay acknowledges it. Node A's signer seals and gift-wraps it, the TLS relay carries it, node B's signer opens the wrap, and node B accepts it only from a trusted peer, keeping one inbox row per sender, recipient and rumor ID, so a replay adds nothing. The same path carries memory-grant requests and answers, and the granting node checks each request." width="800"></p>

**Federation.** Each administrator signs an introduction naming the other node, the directions and the message kinds. Messages are NIP-59 gift wraps that only the recipient can open. The signer does all wrapping and unwrapping, so the controller never holds a private key.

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

Pre-release `0.1.0-alpha.22` is published on [GitHub](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.22), and its three client and library crates (`stratum-node-core`, `stratum-node-config` and `stratum-node-cli`) are on crates.io at the same version, as is `stratum-hub`. The deployment lock and the client checksum are refreshed for it. It is a hardening release that follows an outside review of `0.1.0-alpha.21`; the earlier `0.1.0-alpha.21` is also published.

**What works today.** Install a node, claim it, invite members and give each a pod behind the gate. Run approved applications as isolated jobs on a schedule, with secrets and approved egress. Open a private AI coding workspace with `stratum attach`. Connect two nodes and share memory between them under a grant. Back up, restore and read a hash-chained audit trail. Since `0.1.0-alpha.14`, the node also serves browser origins the operator lists, takes steward invitations, mounts named project directories into a workspace, and runs several nodes on one host.

**In use.** A four-node deployment was upgraded in place from `0.1.0-alpha.20` to `0.1.0-alpha.21` on 12 December 2026. On every node the schema stayed at 10, the public configuration hash was unchanged, the audit chain showed no break in continuity (every `prev_hash` equal to the row before it, no gaps), three peers stayed trusted both ways, and the public origins answered ([record](docs/evidence/step-4f/alpha21-host-run.md)). That check shows continuity, not a re-hash of the chain. The same four nodes had been upgraded from `0.1.0-alpha.19` to `0.1.0-alpha.20` earlier the same day ([record](docs/evidence/step-4f/alpha20-host-run.md)). On the same run, `stratum member release-workspace` freed a removed member's slot on one node and answered an identical repeat of the same request without a second wipe, and a non-administrator key was refused with 403 on an administrator command.

**Roadmap.** The [roadmap](docs/design/roadmap.md) marks these items complete: preflight, fresh install, membership and pods, the public origin, suspension and departure, isolated work and revocation (keys behind the signer, isolated jobs, workspace slots), federation transport, memory access from a federated node, and the JSON-LD profile card. These are built and have been run on a host in part, so their boxes stay open: sessions and the workspace profile (4b), memory and model routing (4c), scheduled jobs with egress and secrets (4f), the forum tier, project mounts, the RVF export sidecar, guided setup, multi-repo workspaces, skills added at run time (first slice released) and the restore half of step 5. Not built, or deferred: service nodes and governed corpus packages, optional sidecars (4d), the rest of step 5 (Obsidian sync, per-member VisionClaw isolation, forum-governed ontology changes) and the Agentbox exchange (4a-live). The [Maturity](#maturity) table gives the host evidence for each.

**Not yet.** Nothing in `0.1.0-alpha.22` has been run on a host. Of `0.1.0-alpha.21`, these parts have not been run on a host: the harness image build with its load check, the refusals of the host's own addresses, `release-workspace` against a member who has not left or a workspace in use, the per-slot directory and egress proxy host commands, and `agy` and OpenCode through the new profile ([what the run did not verify](docs/evidence/step-4f/alpha21-host-run.md#what-this-run-did-not-verify)). No run on rootful Docker is recorded. The time-zone host case waits for the clock changes of 2027. `agy` has not been shown listing the profile's MCP servers. No request has reached a model provider through the gateway. No harness has been seen finishing a decline end to end.

> **Independent review.** The source was reviewed by two outside model families (adversarial security passes and a gap analysis), and every finding was checked against the code before it was accepted. The fixes for the verified findings are released in `0.1.0-alpha.22`. Nothing in them has been run on a host. [The record](docs/review/2026-12-external-review.md) lists each finding, what fixed it, what was refuted and the limits that remain.

## Maturity

Stratum is alpha software. Each part has automated tests; the table says how far each has been run on a real host, with the record of that run.

| Area | On a host | Record |
|---|---|---|
| Install, membership and pods, public origin over TLS | Verified, except that PO24 (a request signed for another origin) passed through a forwarder and not through the tunnel, and the edge's minimum TLS version was left below 1.3 | [Step 2](docs/evidence/step-2/host-trial.md), [public origin](docs/evidence/public-origin/host-run.md) |
| Suspension and departure, isolated jobs and grants, workspace slots | Verified | [3a and 3b-1](docs/evidence/step-3/host-trial.md), [3b-2](docs/evidence/step-3/step-3b2-host-trial.md), [3b-3](docs/evidence/step-3/step-3b3-host-trial.md) |
| Federation between two nodes | Verified | [LAN trial](docs/evidence/step-4/step-4a-lan-federation-trial.md) |
| Memory grants between nodes | Verified on two hosts: six cases at `0.1.0-alpha.12`, the clock case at `0.1.0-alpha.19` (one node's clock, one skew, up to three tries after the correction). Not run: entries written through the member's memory socket (they were inserted by SQL) and `memory remote retrieve` (every request was a search) | [two hosts](docs/evidence/step-4/step-4e-two-host-run.md) |
| Interactive workspaces | Verified | [workspaces](docs/evidence/step-4/step-4b-slice1-host-trial.md) |
| Guided setup | Run in part: `describe`, `check`, the refusals (exits 51 and 17), plan digests and `apply` against a live node, with proposals written by hand. Not run: exit 52 against an older configuration, a `restart`-class change and a proposal written by a model (the record's last line); the record has no case for GS16 (the four harnesses) or the racing-409 clause of GS15 either. The roadmap item is unticked until the host cases pass | [guided setup](docs/evidence/guided-setup/host-run.md) |
| Calendar schedules | Run: an upgrade in place, an hour of schedules, downtime, a suspension, members sharing job slots, and a clock set back (once, with which record belongs to which occurrence inferred from the code) | [schedules](docs/evidence/step-4/step-4f-slice-1-host-run.md) |
| Secrets for jobs | Run on one rootless host; their restore only into a scratch project | [alpha.18](docs/evidence/step-4f/alpha18-host-run.md) |
| External egress for jobs, the server-name check | Run on one rootless host, with an upgrade in place; DNS rebinding only against a local resolver | [alpha.18](docs/evidence/step-4f/alpha18-host-run.md), [alpha.19](docs/evidence/step-4f/alpha19-host-run.md) |
| LAN egress class | Run in part at alpha.20: a job reached a self-hosted model on a point-to-point link (SJ170; whether that is "the operator's LAN" is the owner's reading). A range holding the node host's own address was accepted and dialled, with reach unshown (SJ171, inconclusive). Revocation of an open tunnel and the hostile-view half were not run | [alpha.20](docs/evidence/step-4f/alpha20-host-run.md) |
| Time zones for schedules | Not run: the host case is armed for the clock changes of March and April 2027, and was unchanged by the alpha.20 upgrade | [alpha.19](docs/evidence/step-4f/alpha19-host-run.md), [alpha.20](docs/evidence/step-4f/alpha20-host-run.md) |
| Release of a departed member's workspace slot | Run in part at alpha.21 on one node: the slot was freed and wiped, three audit records written, and an identical repeat answered once without a second wipe. A non-administrator key was refused with 403 on `member list`, not on `release-workspace`. Not run: a member who has not left, a steward's key and a workspace in use | [alpha.21](docs/evidence/step-4f/alpha21-host-run.md#alpha21-checks) |
| Workspace profile, MCP hub, floor file, decline recorder, tabs, skills added at run time | Run in part. Three harnesses (`claude`, `codex`, `opencode`) listed their servers at alpha.20; **`agy` did not** at alpha.20 (it reads a different file from the one the projector wrote). The projector has written the file `agy` reads, `~/.gemini/config/mcp_config.json`, since alpha.21 (P8); no host run since has shown `agy` listing the servers. A real decline end to end has not been run | [hub](docs/evidence/step-4b/hub-host-run.md), [alpha.10](docs/evidence/step-4b/alpha10-host-run.md), [alpha.17](docs/evidence/step-4b/alpha17-host-run.md), [alpha.20](docs/evidence/step-4f/alpha20-host-run.md) |
| Member memory server, workspace egress proxy | Run | [alpha.17](docs/evidence/step-4c/alpha17-host-run.md) |
| Model gateway | Run against a stand-in model, and at alpha.20 against a self-hosted model over a private network (plaintext) with one harness, `opencode`; G35 passed with limits: the meter grew and nothing was estimated, exact per-request match only for the direct stream. No request has reached a model provider | [alpha.17](docs/evidence/step-4c/alpha17-host-run.md), [alpha.18](docs/evidence/step-4f/alpha18-host-run.md), [alpha.20](docs/evidence/step-4f/alpha20-host-run.md) |
| Multi-repo workspaces | Run on an overlay image, not the release image; the harness and network halves not run, and the alpha.20 image had no `meta` | [alpha.19](docs/evidence/multi-repo-workspaces/alpha19-host-run.md) |
| Backup and restore | A restore into fresh volumes verified; a live node's backup restored into a scratch project and started there with no route out. Not run: a restore into the live node's volumes, the tenant side, federation as the restored identity | [Step 2](docs/evidence/step-2/host-trial.md), [alpha.19](docs/evidence/step-5/alpha19-restore-host-run.md) |
| Web front page | Run once in Chrome with a test signing provider, not the PodKey extension | [front page](docs/evidence/web-surface/host-run.md) |
| Project mounts | Run at alpha.20 on one rootless host: PM22 to PM24 and PM31 passed, except that PM31's `reused: true` was inferred. The host check and a second member's control were not run | [alpha.20](docs/evidence/step-4f/alpha20-host-run.md) |
| The JSON-LD profile card | Run on a host at alpha.20: `init` is idempotent, the card is served unsigned (six of the seven permitted fields, no `Last-Modified`) and 37 refusal variants were refused; a card that names another key (or its owner and another) was 404 and `profile show` exited 13 on it (and printed `names owner: yes` for the served card), shown on a second run; the host answer meets clause E3a.14 as reworded (the five fixed fields, `ETag` and `Last-Modified` only when the pod server sends them, and `Vary: Origin` on a node that lists origins). Not settled: E3a.12 says the other-key 404 has identical fields to the non-member 404, and the run saw `Vary: Origin` on the first and not the second (not traced) | [alpha.20](docs/evidence/step-4f/alpha20-host-run.md), [forum run](docs/evidence/step-4f/alpha20-forum-tier-run.md) |
| Browser origins, stewards | Run in part at alpha.20: FT55 (IPv6 by listener table only), FT56 and FT59 passed; the gate's browser-origin answers (FT64, FT66, FT69) were partly shown from one hand-driven browser and by `curl` (the same answers and CORS fields at the gate and through the tunnel), and not through the forum client with a signer; FT57, FT58 and FT60 ran in part; FT61 to FT63, FT65, FT67 and FT68 were not run | [forum run](docs/evidence/step-4f/alpha20-forum-tier-run.md) |
| Signed RVF exports | Pack, verify, tamper and the socket server run on a node host at alpha.20; the hub entry and a read from a workspace run at alpha.20 (with a relay script in place of `socat`); in no image | [alpha.20](docs/evidence/step-4f/alpha20-host-run.md), [run 2](docs/evidence/step-4f/alpha20-host-run-2.md) |

No run on a host with rootful Docker is recorded, and the runs used test members. Four nodes were upgraded in place to `0.1.0-alpha.21` and checked ([record](docs/evidence/step-4f/alpha21-host-run.md)); the changes that run did not reach are listed there and in "Not yet" above. Earlier the same day the same four were upgraded to `0.1.0-alpha.20` ([record](docs/evidence/step-4f/alpha20-host-run.md)): their running containers show `0700` at the mount points that have no volume behind them, while existing volumes stayed at `0755`, no node was started on a volume the fixed image made, and no node was started on volumes the fixed images made. The upgrade to alpha.21 then stopped the alpha.20 `egress-jobs` daemon: it stopped in 0.1 s with exit 0, where the alpha.19 one ignored `SIGTERM` and was killed after ten seconds. The clean stop of the other daemons on `SIGTERM` is shown by tests, with exit codes recorded for some of their stops only.

**Limits the table does not show.** "One profile, every harness" holds on a host for `claude`, `codex` and `opencode` only. At alpha.20 `agy` did not read the profile: `agy mcp list` printed "No MCP servers configured." in a workspace whose projected file held twenty servers ([finding](docs/evidence/step-4f/alpha20-host-run.md#alpha20-findings)). The cause was that the projector wrote a file `agy` does not read. From alpha.21 it writes `~/.gemini/config/mcp_config.json` (the source fix is covered by `p8_agy_servers_are_written_to_config_mcp_config_json`); a host rerun has not been made, so whether `agy` now lists the servers is unshown. No harness has been seen finishing a decline end to end, and the records show a model turn through the model gateway for `opencode` alone.

The [roadmap](docs/design/roadmap.md) gives the state of every feature, the [contracts](docs/expectations/) say what each must do, and the [evidence](docs/evidence/) holds the host-run records.

## Get started

Stratum runs on a headless Linux host with systemd, cgroup v2 and Docker Compose.

**[Set up a node and run your first application](docs/quick-start.md)**: prepare the host, claim the node, configure backups, invite a member and run the bundled report job.

## Resources

- [Deployment and recovery guide](deploy/README.md) · [Command-line reference](crates/stratum-node-cli/README.md) · [Crate documentation](docs/crates/)
- [Design decisions](docs/design/ADR.md) · [Domain model](docs/design/DDD.md) · [Architecture diagrams](https://github.com/DreamLab-AI/VisionFlow/tree/main/docs/diagrams/stratum)
- [Releases](https://github.com/DreamLab-AI/stratum/tags) · [Security reporting](SECURITY.md) · [Licence](LICENSE)
