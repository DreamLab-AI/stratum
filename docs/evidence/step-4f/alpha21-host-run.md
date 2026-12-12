# `0.1.0-alpha.21` host run: the upgrade of four nodes and three checks (12 December 2026)

One run on 12 December 2026, UTC, by one person with scripts written for the day. It upgraded four nodes in place from `0.1.0-alpha.20` to `0.1.0-alpha.21`, then ran three checks of the release's changes on the forum node and the multi-user node. This file is the record behind the host-status lines for the alpha.21 changes in the [README](../../../README.md#maturity) and the [roadmap](../../design/roadmap.md). The release notes' list of what had not been run on a host is [here](https://github.com/DreamLab-AI/stratum/releases/tag/v0.1.0-alpha.21); the last section of this file says which items of it stay unrun.

The values below are counts, modes, status codes and refusal reasons. As in the [alpha.20 record](alpha20-host-run.md), the record leaves out host names, user names, addresses, numeric user IDs, host paths, member names and keys, installation, lease, job, operation and container identifiers, backup names and every hash. No secret was printed. The four nodes are named by role, as at alpha.20: the **forum node**, the **public node**, the **multi-user node** (the one with the egress overlay and the armed calendar installations) and the **acceptance node**.

<a id="alpha21-upgrade"></a>
## The upgrade of four nodes from `0.1.0-alpha.20`

**All four nodes were upgraded and checked; none was rolled back, and nothing needed a repair.** On each, the runner was recreated first and the node project second, as [the guide](../../../deploy/README.md) orders it. The source used for the images was the release tag's archive, byte-identical to the archive used to stage the build. The client crate's checksum in `deploy/stratum-node-cli.sha256` equals the one in the crates.io index. The client binary used was extracted from a built node image. A binary built on another host has a different checksum, so builds are not byte-reproducible across hosts, and the published checksum is verified against the crate archive and not against a binary. Images were built one at a time, with a free-disk gate before each target. The acceptance node's memory image was built in addition, in the node user's rootless daemon, by the same procedure as the others.

### Before and after

| Node | Schema | `public_config_hash` | Audit tail, before to after | Continuity breaks | Peers trusted both ways | Other |
|---|---|---|---|---|---|---|
| Forum node | 10 to 10 | unchanged | same tail through the node upgrade (the later check adds three records, below) | 0 | 3 | 1 active and 2 removed members, slots and installations unchanged; both public origins answered 200 |
| Public node | 10 to 10 | unchanged | +4 across the restart | 0 | 3 to 3 | 8 removed members and 17 installations, same; both public origins answered 200 |
| Multi-user node | 10 to 10 | unchanged | +4 across the restart | 0 | 3 to 3 | members, slots and installations unchanged |
| Acceptance node | 10 to 10 | unchanged | +4 across the restart | 0 | 3 to 3 | 2 active and 4 removed members, slots unchanged (the same two assigned, one free) |

- **The audit grew by four records** on three nodes across the restart, as it did at alpha.20. What the four are was not read.
- **What "the audit chain verifies" means here.** The checkpoint the alpha.21 client prints equals the tail row in the store, and a read-only walk of the audit table found no break in continuity, before and after, on every node. **That is continuity, not a re-hash**, as at alpha.20.
- **`config show` was checked by checksum on the public, multi-user and acceptance nodes** and was identical before and after. The forum node's `public_config_hash` was compared; its `config show` checksum is not recorded.
- **Every container of every node project and every runner was on the alpha.21 image** afterwards, and running. Containers of the other project on the forum host kept their ids and start times.
- **Backups** of state and keys were taken on each host before its upgrade and are kept. No image or volume was removed and nothing was pruned.

### Stop timings

All of these stops were of alpha.20 daemons.

| Node | Runner recreate | Node stop | Signer stop | `egress-jobs` stop | Node project `up -d` |
|---|---|---|---|---|---|
| Forum node | 1.0 s | 0.6 s | 0.1 s | none | 3.0 s |
| Public node | 0.6 s | 0.6 s, exit 0 | 0.1 s, exit 0 | none | 3.2 s |
| Multi-user node | 0.3 s | 0.3 s | 0.1 s | **0.1 s, exit 0** | 1.6 s |
| Acceptance node | 0.8 s | 0.3 s, exit 0 | 0.1 s, exit 0 | none | 2.3 s |

**The `egress-jobs` stop is the first stop of an alpha.20 `egress-jobs` daemon on a host.** At alpha.19 the same stop took 10.1 s and ended in exit 137, because the daemon ignored `SIGTERM`; at alpha.20 it took 0.1 s and exit 0. That closes the "shown by tests only" statement for this one service. It says nothing about the stop of the other daemons beyond the times above (exit codes are recorded for some only, as the table shows), and nothing about alpha.21 daemons, which were not stopped.

### The forum node's wrapper

The forum node was first upgraded with the previous release's `stratum-instance` wrapper left in place (its alpha.21 copy differs; the forum node has no egress overlay, and the compose files differ only in image tags), and its release directory setting changed in its instance file, the old file kept. The alpha.21 wrapper was installed afterwards, byte-identical to the release copy, with the old one kept beside it. `stratum-instance check` passed (one instance, no clash). **One restart through the new wrapper** (2.1 s) restarted all five forum containers in place (same ids, new start times). The node was re-verified: `public_config_hash`, the `config show` checksum and the audit tail were unchanged, three peers were trusted and both public origins answered 200. **A readiness probe inside the wrapper script answered 503 once while the node was still starting; the next read was ready.** The wrapper works out the host-address list itself at each start; the forum node has no egress overlay, so nothing there consumes it.

### Volume root modes

On the forum and public nodes the `signer-admin` and `signer-app` volume roots read mode 0700 after the upgrade; before it they read 0755. This is recorded as observed. The run took the change to be an effect of the alpha.21 image and did not establish how it came about; at alpha.20 the host modes of existing volume roots were unchanged by the upgrade. The same paths were not compared on the multi-user and acceptance nodes in this record.

### Armed schedules and workers

- **The multi-user node's two armed calendar installations** (the ones armed for the clock changes of 2027 at alpha.20) were compared row by row, including the schedule cursor, before and after the upgrade: no difference. Both controls (known differences the comparison must find) were detected. Nothing was uninstalled. The operator workspace workers on that node kept their ids and start times.
- **The acceptance node's running operator workspace worker** had the same container and the same start time before and after; the other worker was exited before and after. Neither was entered or attached to. The operator's MCP hub and its configuration were not touched.
- **The acceptance node's memory server for one member was replaced** by an alpha.21 one with the same options; its log showed the MCP sidecar listening. The alpha.20 container was kept, stopped, with restart policy `no`; it is removable by the operator. Other memory containers on that node and on the multi-user node were not touched.

### Signed member reads

- **Multi-user node:** a member read of their own pod root (`pod ls`, alpha.21 client) listed 6 entries, exit 0.
- **Acceptance node:** the operator member's read listed 2 entries, exit 0.
- **Public node:** no member is active. A signed request from an old member's key got `forbidden: requester is not an active member`: authenticated, then refused. No member read was made.
- **Forum node:** no member read was made (no usable member key).

<a id="alpha21-checks"></a>
## Checks

| Check | Result | Evidence |
|---|---|---|
| A, `stratum member release-workspace` on the forum node | PASS, in part | on a removed member holding a slot, with `--yes` and an operation id: exit 0, 21 entries removed. Before: the slot assigned to that member, a second slot free. After: both slots free. The three pods were unchanged (the member's pod held 6 entries before and after) and `public_config_hash` was unchanged. The audit tail moved by three records, in order `workspace.released`, `workspace.wipe.begun` and `workspace.wipe.done`; a walk of the table found no break. The same request sent again with the same operation id answered exit 0 with the identical answer; the node log shows a second 200 and no second released, wipe-begun or wiped line, and no further audit record. The two invitations outstanding before were untouched |
| B, a non-administrator refused | PASS, on a read command | a key that is not a member of the forum node, on `member list`, got `forbidden: signer is not the administrator`, exit 12, HTTP 403 (twice: text and JSON). The client help text for `release-workspace` showed the command. **The refusal was shown on `member list`, not on `release-workspace` itself, and not with a steward's key** |
| D, the host-address setting reaches the egress overlay (multi-user node) | PASS | the setting held by the node container and by the `egress-jobs` container equals a fresh read-only `stratum-host.sh host-addresses` (four ranges). It was first supplied in the environment of the compose call for that one start only. **It was then made persistent** (a follow-up the same evening): one line was added to the settings file the node's compose start already reads, the file backed up first, its mode and owner unchanged and nothing restarted. Rendering the compose configuration from that file alone, with the variable absent from the shell, showed it present for both the node and `egress-jobs` services and matching the host's own address list. The armed schedules were compared again afterwards with no differences. **Limits:** an address the host gains later is not covered until the line is refreshed, and a node not started through `stratum-instance` needs its operator to set the line. The persistent line was shown by rendering the configuration, not by a restart. The forum node is not applicable (no egress overlay) |

**On the multi-user node's egress configuration:** external egress is off, and `config show` listed no `lan_cidrs` entry, so the new host-address refusal cannot meet an existing range there. After the restart the `egress-jobs` log showed one poll refusal at start (the controller was not up yet) and then that the controller answers again.

## What this run did not verify

- **Check C, the harness image build and its load check** (including the broken-bundle release step): not run. It is not part of a node upgrade, and it needs a host daemon with BuildKit and the crates.io network.
- **The refusals of the host's own addresses** (SJ175a), and the 422 at configuration time for a range that holds one. No range was built to meet them.
- **`release-workspace`** on a member who has not left, with a steward's key, and against a workspace in use (`workspace_in_use`, exit 48).
- **`agy mcp list`** in a workspace, the System, Activity and Federation tabs, and OpenCode through the gateway from the projected configuration (G43). No harness was started in this run.
- **The per-slot directory commands, `remove-slots`, `undo --with-bridges`, `member-dirs` and the egress proxy unit**.
- **Signed member reads** on the public and forum nodes, and **jobs** on any node.
- **A node started on volumes made by the fixed images**, a rootful host and the audit chain by re-hashing.
- **The stop of an alpha.21 daemon.** Every stop was of an alpha.20 one.

## Left behind

Four backups of state and keys, one on each host; the previous wrapper copy and instance file on the forum host; one stopped, alpha.20 memory container on the acceptance node (restart policy `no`); build logs and release directories on the hosts. No image or volume was removed, no repository was written and no worktree was created.
