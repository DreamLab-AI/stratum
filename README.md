<img src="assets/stratum-hero.svg" width="100%" alt="Stratum by dreamlab. Personal pods. Shared compute.">

# Stratum

**Share a Linux machine with a team. Give each person their own data pod, scheduled jobs and coding workspace.**

An operator invites members and approves software. Each member signs in with a Nostr key that stays on their device. They choose which folders an app can use in their [Solid pod](https://solidproject.org/) and can withdraw access while a job is running. The operator has root and can read stored data. [Who you trust](#who-you-trust) explains the limits.

**Rust** · **AGPL-3.0-only** · [Alpha.28 release](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.28) · [Set up a node](docs/quick-start.md) · [Open the TUI](#operator-tui) · [Host results](#where-it-stands)

## At a glance

<img src="assets/tour/at-a-glance.svg" width="100%" alt="Six features on one host, from personal data and scheduled work to federation and recovery.">

- **[Personal pods](docs/web-surface.md).** List, upload and download files from the CLI or a browser with a NIP-07 signing extension. The gate checks membership and signatures. Only the owner's validated profile card is public pod data.
- **[Vault sync](docs/vault-sync.md).** Mirror a notes folder with `stratum vault`. A completed push publishes one manifest. If two editors change the same note, sync keeps a conflict copy. The pod stores content by hash, so you cannot share an individual note by name.
- **[Scheduled jobs](docs/scheduled-jobs.md).** Run an approved image on demand or by cron in a named time zone. After downtime, Stratum makes up at most the latest missed run, or skips it with `--missed skip`. Each installation runs one job at a time.
- **[AI coding workspaces](docs/workspace-defaults.md).** Use `stratum attach` to open your own tmux session. One TOML profile configures Claude Code, Codex, agy and OpenCode. The host trial has yet to show agy loading the profile. [Mount projects](docs/project-mounts.md) by name and reach tools, memory and a metered model gateway over host sockets.
- **[Federation](docs/memory-grants.md).** Administrators introduce two nodes. A member can then give one person on the peer read access to named memory namespaces until a chosen expiry. The nodes exchange wrapped Nostr messages over a hybrid TLS 1.3 link.
- **[Operations](deploy/README.md#back-up).** Suspend access, trace administrative changes in a hash-chained audit log, verify [signed exports](docs/rvf-exports.md) offline and restore encrypted backups. You can run [several nodes on one host](deploy/host/README.md#several-nodes-on-one-host-stratum-instance).

## Operator TUI

Use `stratum tui` to check a node without changing it. Start on **Status** to see whether the signer and pod are reachable. Switch to **Audit** to investigate a change or **Upgrade** to compare versions.

<a href="assets/tour/tui.svg"><img src="assets/tour/tui.svg" width="100%" alt="Read-only terminal demo. Status shows a ready node with a pinned DID and no exchange check. Help lists the keys. Upgrade compares the node and client."></a>

[Open the animation at full size](assets/tour/tui.svg). The frames come from the terminal renderer with example data. At release time, the TUI tests used a simulated terminal and SSH connection. The tour slows down the splash so you can read it.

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

### One report, two folders

Suppose you want a daily inventory of files. The bundled [report application](crates/stratum-report/manifests/report.json) lists one folder and writes a JSON digest into another. It needs no access to your private notes.

<img src="assets/tour/sealed-job.svg" width="100%" alt="The report job reads reports-input/ with GET and HEAD. Its grant also allows GET, HEAD and PUT in reports/ for the JSON result.">

1. **The operator approves the image** by ID. You review the two changes to your pod's access rules and sign them on your device.
2. **The runner starts the job** with a read-only root and no network interface. A socket connects it to a proxy that checks the run's lease. The signer holds a separate key for this installation.
3. **You fetch the result** from `reports/`. Run `stratum app withdraw <installation>` to stop active work, remove the grant and destroy the installation key.

The [quick start](docs/quick-start.md) walks through this example. Other apps can request [secrets](docs/scheduled-jobs.md#secrets) once per run. [Outbound access](docs/scheduled-jobs.md#approved-egress) defaults to off and requires a manifest declaration, operator approval, an enabled node and member consent.

## Where it stands

### Wins on real hosts

| Result | How it was checked |
| --- | --- |
| **32 in-place upgrades** | Four nodes moved across eight version changes from alpha.19 to alpha.27 without a rollback. The records cover audit continuity without re-hashing the chain. [Release history](docs/status.md#where-it-stands) |
| **Pod access to the admin listener closed on all four nodes** | After alpha.27, the pod server's network namespace could no longer connect to the admin listener. Host loopback still worked. [Before and after](docs/evidence/step-5/alpha27-host-run.md#alpha27-listener) |
| **A backup restored into fresh volumes** | The alpha.25 drill also caught two faults, one in memory restore and one in backup recipient recovery. Both have since been fixed. Replacing live volumes remains untested. [Restore drill](docs/evidence/step-5/alpha25-host-run.md) |
| **Both edits survived a conflict** | Two folders on one machine edited the same note. Sync kept the other version alongside it. [Vault run](docs/evidence/step-5/alpha26-host-run.md#alpha26-vault) |
| **Two hosts exchanged memory under a grant** | The trial used entries seeded by SQL and did not exercise `memory remote retrieve`. [Two-host trial](docs/evidence/step-4/step-4e-two-host-run.md) |

<details>
<summary>Watch the vault conflict play out in a terminal</summary>

<img src="assets/tour/vault-terminal.svg" width="100%" alt="Two folders sync three notes, make competing edits to One.md and keep a conflict copy at revision 3.">

Shortened output from the host run, with names changed and comments added.

</details>

## Maturity

Stratum is **alpha software**. At publication, the new alpha.28 features still awaited their first live host run. The [host ledger](docs/status.md#maturity) separates automated coverage from real deployments. The browser trial used a test signer. The model gateway has yet to reach a provider in a host trial, and the vault trial covered a handful of notes on one machine. See the [external source review](docs/review/2026-12-external-review.md) for findings and their disposition.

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
