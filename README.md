<p align="center">
  <img src="assets/stratum-hero.svg" alt="Stratum — personal data pods on a shared host" width="100%">
</p>

Stratum lets a group run applications on one machine while each member controls access to their own data. The operator invites members and approves the software the node can run. Each member brings a Nostr key, gets a personal [Solid pod](https://solidproject.org/), and decides which applications may read or write which parts of it.

## How it works

Take the report application that ships with Stratum. The operator approves its container image. When a member installs it, the client shows the exact changes it will make to their pod’s access rules. The member signs a grant allowing the application to read the input directory and write to the reports directory.

Each run starts an isolated job on a separate rootless container daemon. The job has no direct network access. Its connection to the pod goes through a proxy that checks the grant and asks the node’s signer to sign the request with a key specific to that installation. The member’s private key stays on their device. Withdrawing the grant stops running work and removes the application’s access.

Applications that need scratch space can also request a fixed-size workspace. A member can grant read-only or writable access. Filling one member’s workspace leaves the others’ capacity intact. [Workspace trial](docs/evidence/step-3/step-3b3-host-trial.md)

## Who you trust

Members control their pod permissions and can export their data. The operator can suspend a member, back up the node and restore it. Administrative changes leave a hash-chained audit trail. The operator also has root access to the host and can read data stored there. Members who need confidentiality from the operator must encrypt that data on their own devices.

Node backups encrypt pod data, configuration and key material. Workspaces are scratch storage and are excluded from backups. [Deployment and recovery guide](deploy/README.md)

## Quick start

Stratum is in alpha. The administrator and member endpoints bind to loopback. You can run it on a headless Linux host over SSH. The host needs systemd, cgroup v2 and Docker Compose with separate rootless daemons for the node and its jobs.

**[Set up a node and run your first application](docs/quick-start.md)** walks through preparing the host, claiming the node, configuring backups, inviting a member and running the report job. For workspace slots on btrfs, use the corrected host installer from commit `94ce9b6` or later.

## Roadmap

Local pods, isolated jobs and per-member workspaces run today. The next milestone is federation between two nodes on a LAN. Public ingress is parked. Agent sessions, per-member memory, model routing and vault sync are planned. [Full roadmap](docs/design/roadmap.md)

## Project resources

- [Architecture diagrams](docs/diagrams/README.md) and [design decisions](docs/design/ADR.md)
- [Command-line reference](crates/stratum-node-cli/README.md) and [releases](https://github.com/DreamLab-AI/stratum/tags)
- [Private security reporting](SECURITY.md) and [AGPL-3.0-only licence](LICENSE)
