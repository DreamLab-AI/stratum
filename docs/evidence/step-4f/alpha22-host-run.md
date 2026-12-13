# `0.1.0-alpha.22` host run: the upgrade of four nodes and the checks (12 and 13 December 2026)

One run on 12 December 2026, UTC (the last check, the repeat of the attach replay, ran just after midnight on 13 December), by one person with scripts written for the day. It upgraded four nodes in place from `0.1.0-alpha.21` to `0.1.0-alpha.22`, moved the host services that were already installed where the operator allowed it, and ran the checks of the release's changes that the nodes allowed. This file is the record behind the host-status lines for the alpha.22 changes in the [README](../../../README.md#maturity) and the [roadmap](../../design/roadmap.md).

The values below are counts, modes, status codes and refusal reasons. As in the [alpha.21 record](alpha21-host-run.md), the record leaves out host names, user names, addresses, numeric user IDs, host paths, member names and keys, installation, lease, job, operation and container identifiers, backup names and every hash. No secret was printed. The four nodes are named by role, as at alpha.21: the **forum node**, the **public node** (the other node on the forum node's host), the **multi-user node** and the **acceptance node**.

<a id="alpha22-upgrade"></a>
## The upgrade of four nodes from `0.1.0-alpha.21`

**All four nodes were upgraded and checked; none was rolled back, and nothing needed a repair.** On each, the runner was recreated first and the node project second, as [the guide](../../../deploy/README.md) orders it. The images were built from the release tag's archive, whose checksum was compared with the one published for the release. The client crate's checksum in `deploy/stratum-node-cli.sha256` equals the archive the registry serves. Images were built one at a time on each host, and each host had at least 124 GB free before and after.

### Before and after

| Node | Schema | `public_config_hash` | Audit tail, before to after | Continuity breaks | Peers trusted both ways | Other |
|---|---|---|---|---|---|---|
| Forum node | 10 to 10 | unchanged | same tail (+0) | 0 | 3 | 1 active and 2 removed members, slots free, the two outstanding invitations still issued; both public origins answered 200 |
| Public node | 10 to 10 | unchanged | +1 at the restart, +1 two minutes later, then none | 0 | 3 | 8 removed members; both public origins answered 200 |
| Multi-user node | 10 to 10 | unchanged | +1 at the restart, +1 a minute later, then none | 0 | 3 | 3 active and 6 removed members; slots unchanged |
| Acceptance node | 10 to 10 | unchanged | same tail (+0) | 0 | 3 | 2 active and 4 removed members; slots unchanged |

- **The audit grew by fewer records than at alpha.21** (there it grew by four on three nodes). The new records on the public and multi-user nodes were read this time: every one is a `federation.message_rejected` record. Which peer message was rejected, and why it recurs for about two minutes after a restart, was not looked into.
- **"The audit chain verifies" means continuity, not a re-hash**, as at alpha.21: the checkpoint the client prints equals the tail row in the store, and a read-only walk of the audit table found no break in continuity before or after, on every node.
- **`config show` was identical by checksum** before and after on all four nodes.
- **Every container of every node project and every runner was on the alpha.22 image** afterwards, and running. Containers of the other project on the forum host kept their ids and start times during the forum node's upgrade.
- **Backups** of state and keys were taken on each host before its upgrade and are kept. No image or volume was removed and nothing was pruned.

### Stop timings

All of these stops were of alpha.21 daemons.

| Node | Runner recreate | Node stop | Signer stop | `egress-jobs` stop | Node project `up -d` |
|---|---|---|---|---|---|
| Forum node | 0.8 s | 0.6 s, exit 0 | 0.1 s, exit 0 | none | 2.8 s |
| Public node | 0.5 s | 0.6 s, exit 0 | 0.1 s, exit 0 | none | 3.1 s |
| Multi-user node | 0.3 s | 0.3 s, exit 0 | 0.1 s, exit 0 | 0.1 s, exit 0 | 1.7 s |
| Acceptance node | 0.9 s | 0.3 s, exit 0 | 0.1 s, exit 0 | none | 2.5 s |

### The forum node's wrapper

The alpha.22 `stratum-instance` wrapper was installed on the forum host with the previous copy kept beside it, then its own `check` passed (one instance file, no clash). The forum node's release directory setting was changed in its instance file, the old file kept.

### Volume root modes

On the forum and public nodes the `signer-admin` and `signer-app` volume roots read mode 0700 after the upgrade, as at alpha.21 (the other volume roots 0755). The alpha.21 record took this to be an effect of the alpha.21 image. **That was wrong about the image:** the `Dockerfile` has made those mount points 0700 since alpha.20. What changed is only the mode of the existing volume roots. The likely cause, not tested, is that those two volumes hold only sockets and are empty at each start, so Docker copies the image's mount-point mode into them, while volumes that hold data keep the mode they were first given.

### Workers, armed schedules and the host services

- **Operator workspace workers kept their ids and start times** through the upgrade on both nodes that have them. The acceptance node's running worker, whose settings equal what the alpha.22 runner computes (image, memory, swap, pids and CPUs), is expected to be kept at its member's next attach; nothing was attached to it, and its other worker stayed exited. That prediction rests on reading the comparison in the code and on the multi-user node's workers being reused at an attach (below), not on an attach to the acceptance node's worker.
- **The multi-user node's two armed calendar installations** were compared row by row, including the schedule cursor, before the upgrade, after it and again at the end of the tests: no difference. Both controls (known differences the comparison must find) were detected. Nothing was uninstalled.
- **Host services on the multi-user node** were replaced with alpha.22 static builds (the old binaries kept beside them) and restarted: the MCP hub (alpha.18), the telemetry service (alpha.14) and the egress proxy. The hub accepted its configuration under its own `--check` before the swap, and a raw MCP `initialize` request to one configured server over the hub's socket was answered with the server's identity both before and after the swap. The egress proxy came back under the same user and socket and refused a CONNECT to a host off its allowlist (403). The host-address setting held by the node and egress-jobs containers equals a fresh read-only read of the host's addresses. The new connection caps and idle defaults could not be shown in effect (no option in `--help`, nothing in the start line). No unit showed `EPERM`. Two workspace workers still mounted the egress directory afterwards; the end-to-end path through the proxy to an allowed host was **not** exercised (egress stays off on every node).
- **Host services on the acceptance node** (egress proxy, sidecar relay, hub, telemetry) were left as they were, by the operator's decision; the commands and interruptions for an upgrade were written down for the owner.
- **The forum host's egress proxy** (a hand-made unit) was replaced and restarted: same user, same socket, 403 for a host off its allowlist, no `EPERM`.

<a id="alpha22-checks"></a>
## Checks

| Check | Result | Evidence |
|---|---|---|
| Replay of a captured attach request (multi-user node) | PASS | one signed attach request, sent through a recording proxy that answered it once and opened no stream (so no client was attached to any session): 200, and the body holds the expected keys (values not printed). The byte-identical request sent again at once, twice: **401 both times, envelope code `unauthorized`, message "this signed request has already been used"**, the replay set's own refusal. The node's log shows the attach ticket issued once, then one 200 and two 401 for the attach route; the gate's log shows the same three statuses and names no reason. A first attempt, which replayed the attach and stream requests about 40 s after signing, also got 401, but its logs did not name the cause, and it left a 24 by 80 client on a member's existing tmux session for about 40 s. **That a replay costs no ticket was not measured** |
| Gate start hold (multi-user node's gate, restarted by `docker restart`) | PASS | the first write after the restart got 503 with `Retry-After` 6 and envelope code `gate_unavailable`; the alpha.22 client said "the gate is busy (503); retrying in 6 s, signed afresh" and succeeded (201) after 6 s. A write dated 12 s ahead of the gate (a test build of the client with its clock set forward, discarded afterwards) got 401, "the client's clock is ahead of this gate's". **The alpha.21 client also retried the 503 on `pod put`** (its source has the same busy-retry path): commands that already had a busy retry retried at alpha.21 too, so the documentation's statement that an alpha.21 client reports the 503 as an error can only hold for commands without one, which was not tried. Every request the gate saw in the two restart windows was the one test member's. **It was run on the multi-user node, not the public node:** the member check comes before the time checks, and the public node has no active member |
| A non-administrator refused on `release-workspace` (multi-user node) | PASS | a key that is not a member, on a removed member's `release-workspace` with `--yes`: `forbidden: signer is not the administrator`, exit 12 (text and JSON); the node logged 403 |
| The slim harness image build and its load check (check C, one host) | PASS, with a correction to the guide | staged without `nix-store` (the fallback path), 1.2 GB context. The unmodified context built (1.5 GB image) in 78 s and passed the load check. With the glibc store path removed the build **failed** at the load step (binary cannot be executed, status 127). With the guide's second variant (`*-gcc-*-lib` and `*-gcc-*-libgcc` removed) the build **passed**: on this host the second glob does not match the path `xgcc-…-libgcc`, which also holds `libgcc_s.so.1`. With every store path that holds it removed the build failed at the load step ("libgcc_s.so.1: cannot open shared object file"). The guide's glob should read `*gcc-*-libgcc`. The images were removed afterwards, and the image was set as no node's workspace image. **No workspace was started from it**, so the tabs and `agy mcp list` are not checked |
| Relay unit with a `container =` target and a TCP target (forum host, torn down) | PASS | alpha.22 relay and its hardened unit with a minimal configuration (root, mode 0600): one TCP target on localhost and one `container =` target on a throwaway container run with no network. `systemd-analyze verify` exit 0; a read through each target returned its answer; the journal held no `EPERM`; the unit's capability set was `CAP_CHOWN`, `CAP_FOWNER`, `CAP_SYS_PTRACE`, `CAP_SYS_ADMIN`. The unit carries `RestrictNamespaces=net` and the `container =` read worked through `setns` with no `EPERM`. **The unit cannot open a Docker socket that root does not own** (`Permission denied`, as intended without `CAP_DAC_OVERRIDE`), so a root-owned proxy of the tenant daemon's socket stood in for `/var/run/docker.sock`. Everything added was removed and the host compared equal before and after |

### Not run, with the reason

| Check | Why |
|---|---|
| Operation id bound to the member (reuse of a finished id for another member's slot answers 409) | no removed member holds a slot on a node where the check was allowed, and `release-workspace` for one that holds none answers `conflict: the member holds no workspace slot to release` (exit 14) before any operation is recorded, so no finished operation existed to reuse |
| The cgroup read-back on a newly created worker | no node offered a member who could create a worker without breaking a rule: the multi-user node's one member without a worker is refused first (`workspace_unavailable`: the model gateway has no socket directory for that member); the forum and public nodes have no usable member key; the acceptance node's workers must not be recreated |
| `egress install` and `egress check` (the `stratum-egress` account) | the installed egress units are hand-made and predate the template; the dry run for the forum instance **refuses at its first precondition** (the instance's configured socket is not the template's), exit 2, changing nothing |
| A connection over a cap (relay 512 streams, hub caps, idle limits) | nothing cheap that does not disturb a node's members |

## What this run did not verify

- **That a replayed request costs no ticket**, the limit of four live tickets and the 429 `rate_limited` answer to a full ticket table. The replay of a **stream** request was not attributed to the single-use check.
- **The runner's cgroup read-back**, its `limits` refusal on a daemon without delegation, and **the acceptance node's worker at its member's next attach** (predicted from the code: kept).
- **The operation id bound to a member**, in either the release or the wipe command.
- **The egress proxy's new connection caps and idle timeouts**, and the proxy as the `stratum-egress` account.
- **The alpha.22 hardened units for the hub and the telemetry service.** The multi-user node runs the new binaries on their old unit files, so the hardened telemetry unit with a real probe is still open.
- **A member's workspace reaching an MCP server through the replaced hub**; only the hub's socket was read, as the host's superuser.
- **Workspace egress end to end** after the proxy swap.
- **The slim harness image in a workspace** (tabs, `agy mcp list`).
- **The host services on the acceptance node** and **a rootful host**.
- **The cause of the audit records** beyond their action name, and **the audit chain by re-hashing**.
