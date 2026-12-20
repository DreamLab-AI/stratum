# Capabilities in full

The complete list of what a Stratum node offers, as the repository [README](../README.md) gave it up to `0.1.0-alpha.26`, moved here word for word when the README became a short tour (only link targets were changed for this file's place). How far each part has been run on a real host is in the [host status ledger](status.md).

## Your data, under your key

- **A pod per member.** A gate checks membership on every request, and the pod server enforces access itself.
- **Grants you sign.** An application reads or writes only the folders you granted it, in a change your own client signs. Withdraw the grant and running work stops.
- **A front page in the browser.** Open the node's address, sign in with a NIP-07 extension such as PodKey, and list, upload and download your files, read your profile card and manage your applications. No password, no cookie: every request is signed by the extension. [Guide](guides/web-surface.md)
- **A profile card the public can read.** Each member publishes one JSON-LD card at `profile/card.jsonld`, the only thing the gate serves without a signature, and only while the card names its owner and nobody else.
- **Your pod from other sites.** A website the operator lists can make the same signed requests from the browser, so a forum or an application elsewhere can use a member's pod without holding their key.

## Applications that cannot wander

- **Isolated jobs.** Approved container images run on a separate rootless Docker daemon with no network. Each installation gets its own key, held by the node's signer.
- **One way out.** A job reaches a pod only through a socket opened for that run, and only the pod of the member who installed it.
- **On your schedule.** Run an application on a calendar you choose, written as a cron line, in UTC or in an IANA time zone (`--tz Europe/London`; the host case waits for the real clock changes of 2027). After downtime a run is made up once, not in a burst, and an application that must never run late can say so. [Guide](guides/scheduled-jobs.md)
- **Secrets that stay out of the image.** A member gives an application a secret with `stratum app secret set`. The node's signer holds it on its own volume and releases it once per run to the job over its lease socket: never in the environment or the image, and never in the audit log. A restore onto a fresh node leaves secrets marked `missing` rather than guessing. [Guide](guides/scheduled-jobs.md#secrets)
- **Egress you approve, name by name.** Off by default. A job reaches an external destination only when four things hold: the manifest declares it, the administrator approves it for that application, the node's switch is on, and the member consents to the exact terms by hash. A separate service makes the connection. It refuses private, loopback, link-local, metadata and translated address forms, and, from `0.1.0-alpha.21`, the node host's own addresses when the host-address list is set (`stratum-instance` sets it at start), including a listed name that answers with one, and counts bytes per run and per day; an external tunnel must open with a TLS hello naming the destination. A LAN class, for named devices inside ranges the operator writes, is also off by default, has run on a host only in part (SJ170 passed at alpha.20; SJ171 inconclusive), and has firewall rules documented for rootful Docker only. [Guide](guides/scheduled-jobs.md#approved-egress)
- **A fair share.** One run per installation at a time and a cap on each member's concurrent jobs, so nobody's work crowds out anyone else's.

## AI coding workspaces

- **A private, persistent workspace.** `stratum attach` opens your own `tmux` session in your own container: read-only root, no network interface, your files on a fixed-size slot.
- **Four harnesses, ready to use.** `claude`, `codex`, `agy` and `opencode` in a default tab layout, with logins that persist. [Workspace defaults](guides/workspace-defaults.md)
- **One profile, every harness.** A single TOML document declares the MCP servers, hooks, settings and instructions a workspace gets, and is written into each harness on attach.
- **Tools without the secrets.** The MCP hub runs servers on the host and serves them over Unix sockets, so a hub server's credentials never enter a workspace. A member's own credentials can: the operator may give a workspace an `env` file that every process in it can read ([what a workspace can reach](../deploy/README.md#what-a-workspace-can-reach-and-how-to-narrow-it)). No shipped registry entry names a host outside the node.
- **Models on a budget.** The model gateway keeps API keys on the host, gives each member their own routes, asks consent for remote ones and meters tokens or cost per member.
- **Slots you can release.** The administrator can free a departed member's workspace slot at once with `stratum member release-workspace`, instead of waiting for the grace period to end. The slot's files are wiped, one audit record is written, and the member's pod data is left alone. Added in `0.1.0-alpha.21`.
- **Your projects, mounted.** The operator can mount named host directories into one member's workspace, read-only or read-write, and a mount that is withdrawn is gone at the next start. [Guide](guides/project-mounts.md)
- **Memory of your own.** A per-member memory server with its own database, plus governed access to an operator's shared memory.
- **Named hosts only.** Outbound traffic goes through an allowlisting HTTPS proxy that refuses private and loopback addresses. A single-operator node may instead run it with `--allow-any-public-host`, which lets any public host through and still refuses private, loopback and metadata addresses; it is wrong for a node with other members ([workspace defaults](guides/workspace-defaults.md#open-egress-for-a-single-operator-node)).
- **A floor the operator sets.** One read-only instruction file reaches every workspace, and a session that declines a task has its words kept verbatim for the member.

## Nodes that talk to each other

- **Federation.** Nodes exchange gift-wrapped Nostr messages through a TLS 1.3 relay with hybrid post-quantum key exchange. A node accepts messages only from peers its administrator introduced, stores each once, and can withdraw trust with an audit record.
- **Memory shared on your terms.** Grant one person on a trusted peer node read access to named parts of your memory, with an expiry you set. Their signed request is checked against your grant and answered once. [Guide](guides/memory-grants.md)

## Operations you can account for

- **Encrypted backups.** Store, configuration and pods are encrypted with `age`; signer keys go only to post-quantum hybrid recipients. Restore runs offline and is verified before the node starts.
- **A hash-chained audit trail** of every administrative change. Secret releases and egress use (bytes and refusals per run and destination) are recorded as well, never a value or any content.
- **Signed exports you can check offline.** The `stratum-rvf` sidecar (a separate Cargo workspace, off by default) seals records into a signed RVF store with a separate pin record and refuses a changed, truncated, rolled-back or re-signed copy; it can also serve both over a local MCP socket. No node or network needed. [Guide](guides/rvf-exports.md)
- **Suspension that takes effect at once.** Suspending a member stops their jobs and closes their sessions.
- **Stewards who can invite.** Members the administrator names may invite new keys while the node has room, and hold no other power. [Guide](../deploy/README.md#naming-a-steward)
- **One gateway and one hub per node.** A second copy refuses to start instead of taking over the first one's sockets, and a workspace whose mount source is missing is refused with a plain message.
- **Several nodes on one host.** Each node has one instance file, and `stratum-instance` refuses to start two that would share a port, project name or directory. [Guide](../deploy/host/README.md#several-nodes-on-one-host-stratum-instance)
