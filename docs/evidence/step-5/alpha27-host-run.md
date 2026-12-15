# `0.1.0-alpha.27` host run: the upgrade of four nodes and the administrator listener (15 December 2026)

One run on 15 December 2026, UTC, by one person, after the `0.1.0-alpha.27` tag (tag `v0.1.0-alpha.27`, commit `be4264fc`). **All four nodes were upgraded in place from `0.1.0-alpha.26` and read with the alpha.27 client. The change to the administrator listener (issue 123) was then read on all four, before and after the upgrade.** This file is the record behind the host-status lines for the alpha.27 changes in the [README](../../../README.md#maturity) and the [upgrade guide](../../../deploy/README.md#what-has-been-run-on-a-host-alpha27-and-what-has-not).

As in the [alpha.26 record](alpha26-host-run.md), the values below are counts, modes, durations, status codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, domain names, member names and keys, container and operation identifiers, backup names and every hash. No secret was printed.

**How to read the results.** Each check says what was seen. Where a result rests on a log line or on the code and was not seen on a host, the text says so. **Nothing in this run was a throwaway instance: the four nodes are real.** Nothing was written to a member's pod.

<a id="alpha27-upgrade"></a>
## The upgrade of four nodes from `0.1.0-alpha.26`

**Each node was upgraded in place and nothing was rolled back or repaired.** The four are the same as in the alpha.26 record: a forum-tier node and a second node on one host, a two-member node on a second host, and the multi-user node (two container daemons, rootless) on a third. The order was the forum-tier node, the second node on its host, the two-member node, then the multi-user node. The four upgrades ran between about 02:45 and 02:47 UTC.

- **Node images only.** The images (node, gate, signer, pod proxy, pod server and runner, and egress-jobs on the multi-user node) were built once per host from a `git archive` of the tag, every target with exit 0, and the runner image loaded into the tenant daemon where there is one. The build script compares the archive's checksum with the expected one before unpacking and stops on a mismatch; no mismatch was recorded. **No host service was rebuilt or restarted**: the relay, the egress proxy, the hub and the telemetry service stayed as they were. The host facts (service state, start times, restart counts, binary checksums, the relay's unit text, established peers) were read on the multi-user node's host **before** the upgrade only, so unlike the alpha.26 run there is no after-reading to compare; the scripts that ran do not touch those services.
- **The relay was deliberately left at its old version.** The [upgrade guide](../../../deploy/README.md#upgrading-from-010-alpha26) says to rebuild and reinstall `stratum-relay` on a federating node, because `stratum-host.sh check` fails on any difference from `RELEASE_VERSION`. That was not done here, so **on every node here that federates, `stratum-host.sh check` would report the relay as differing. It was not run.** No source of the relay changed between the tags.
- **Order, on every node.** The runner (tenant project) was recreated first (0.3 to 1.0 s). Then the node and signer containers were stopped, and on the multi-user node the egress-jobs container too: the node in 0.3 to 0.6 s, the signer in 0.1 to 0.2 s, egress-jobs in 0.1 s, every exit 0. The state and keys volumes were copied aside (a backup directory on the host; sizes 488 KiB to 187 MiB). Then the node project was recreated with `compose up -d` in 1.7 to 2.9 s, and `/readyz` answered 200 with version `0.1.0-alpha.27` on all four (the pod server it reports stayed at its pinned `0.5.0-alpha.28`). The alpha.26 images were not removed (the scripts never remove an image; no image list was taken afterwards).
- **Compose files.** On the three nodes not run through `stratum-instance` the files and environment file came from the running containers' labels (with the release directory swapped for the alpha.27 one), so each node came back with the overlays it had; the egress bridge of the multi-user node was taken from its running egress container. The scripts' own "compose files" counts include the environment file; the layouts are listed under the administrator listener below.
- **Before and after.** The store counts in the table are from the operator's own queries of each node's store, taken before and after the upgrade of that node (identical on all four). The alpha.27 client was read **after** the upgrade only (no alpha.27 reading was taken before it). Its baseline is the alpha.26 client's post-upgrade reading of the same node, taken on 14 December, about six hours earlier, and the two were the same on every line except the version, the clock and, on the two-member node, one pod-root entry (described below):

| Node | Schema | Audit rows | Tail sequence and hash | Members (active, removed) | Installations | `backup list` | Peers trusted both ways |
|---|---|---|---|---|---|---|---|
| Forum-tier | 10 before and after | 75 | same | 1, 2 | 0 | 0 backups | 3 |
| Second node, same host | 10 before and after | 1,059 | same | 0, 12 | 17 | 1, verifying | 3 |
| Two-member node | 10 before and after | 1,635 | same | 2, 4 | 11 | 1, verifying | 3 |
| Multi-user node | 10 before and after | 23,230 | same | 3, 8 | 13 | 5, all verifying | 3 |

  `status` read ready and the restore hold line was absent (not held) on each. The `public_config_hash` was identical to its alpha.26 value on each node, and so was the digest of `config show`; the audit checkpoint also matched. The audit chain showed 0 continuity breaks in the node's own store on each, before and after. The workspace slot table (slot, state, owner prefix, generation) was the same before and after on every node.
- **Armed calendar installations (multi-user node).** There were 2 armed rows. They were compared field by field before and after the upgrade: no differences. The comparison's two negative controls, an altered time zone on one row and a dropped row, were each detected.
- **Long-running workspaces kept their identity.** On the multi-user node the two long-running member workspaces kept their container identifiers and start times across the runner recreation and the node recreation (read after the runner step and in the final snapshot). On the two-member node the one running workspace kept its identifier and start time (read after the node recreation and in the final snapshot; a second workspace there was already stopped, from 12 December, and stayed so).
- **Signed member reads with the alpha.27 client.** A read of the member's own pod root succeeded (exit 0) on the two-member node and the multi-user node, where the operator holds a member key. On the two-member node the listing has one entry more than the alpha.26 post-upgrade reading, a `vault/` container; that reading was taken before the alpha.26 vault run, which left an empty vault in a member's pod, and this is consistent with it (not checked further). The second node on the forum host has no active member (all 12 removed): a read as a former member was refused with `forbidden: requester is not an active member`, as expected. On the forum-tier node the one active member's key is not held by the operator, so only the **public gateways** were checked: the two gateway addresses the check uses each answered HTTP 200, in the checks of both nodes on that host; no signed read was made there.
- **`stratum backup list`** answered with exit 0 on all four nodes, with the same lists as at alpha.26.
- **Signer at start.** On the two-member node the controller logged once, 0.5 s after the node container started, `signer unreachable at start; serving degraded until it answers`; `/readyz` then answered 200 and the node read ready at the later check. On the second node on the forum host the node log read after the start showed no error line (information, warning and listening lines were filtered out of that view). On the multi-user node a search of the controller's log for signer, federation and subscription lines found only the federation relay subscription connected (within 1 s of the node starting) and no signer line. No node log was read on the forum-tier node.

**Not shown by the upgrade:** the host services at alpha.27 (they were not rebuilt and were not read afterwards), `stratum-host.sh check`, a rollback, and a node on an older Compose.

<a id="alpha27-wrapper"></a>
## The one node run through `stratum-instance`

Only the forum-tier node is started through `stratum-instance`. The other three are run with plain `docker compose` and the files their containers name, so **the wrapper's own refusal did not run on three of the four nodes.**

- The installed wrapper was byte-identical to the stored copies from alpha.22 to alpha.26. It was saved aside and the alpha.27 wrapper installed. Its `check` passed (one instance file, no clash).
- The instance file's `STRATUM_RELEASE_DIR` was changed to the alpha.27 release directory (the old file saved aside, contents not printed); the file had no tenant release-directory line and no egress host-address line.
- Before anything was stopped, the wrapper's `node config` was run and the release's own `admin_listener_problems` function was applied to the resolved configuration: it printed nothing. The wrapper's standard error during `node config` held 0 `WARNING` or `REFUSED` lines. The output of the following `node up -d` was cut to its last four lines in the script, so **whether `up` printed a warning is not recorded**; it did not refuse (the node started, in 2.9 s).
- The post-upgrade command in the [upgrade guide](../../../deploy/README.md#the-administrator-listener-binds-one-network-issue-123) (`stratum-instance <instance> node config node | grep -A1 -e '- --listen$'`) **was not run in that form.** The script ran the wrapper's `node config` without the service name and kept only the first match, which was a listener on port 7461 that is not the administrator alias (another service's). So the forum-tier node's resolved `--listen` for the node service was not read from its configuration; its listener is shown by the listening rows below.

<a id="alpha27-listener"></a>
## The administrator listener (issue 123) on four nodes

A read-only probe was run as root on each host before the upgrade (02:41 UTC), after the first node was upgraded (02:45) and after all four were (02:55 to 02:56). It uses `/healthz` only. For each node it read the listening rows on port 7460 in the node's network namespace, which network the published port lands on, and sent `GET /healthz` with `Host: 127.0.0.1:7460` from inside the **pod server's network namespace** (entered from the host with `nsenter`, not from a process in the pod's container) to the node's address on each of the node's three networks (`node-pod`, `node-edge`, `federation`).

| | Before the upgrade, all four nodes | After the upgrade, all four nodes |
|---|---|---|
| Listening rows on 7460 | one, the wildcard address | one, a single address (a private-network address, not the wildcard) |
| Request from the pod's namespace to the node's address on `node-pod` | `/healthz` answered 200 | curl error 7, could not connect (status 000) |
| The same request on the `federation` and `node-edge` networks | curl error 7, could not connect | curl error 7, could not connect |
| Published port on the host's loopback | `/healthz` 200 | `/healthz` 200 |
| Network the published port lands on | `federation` | `federation` |

- **The mid reading** (02:45) covered three of the four nodes and caught the forum-tier node after its upgrade and the other two before: the forum-tier node showed the after pattern and the other two the before pattern, so the change followed the upgrade of each node and not the clock.
- **What this shows:** the process in the pod server's namespace got an answer from the administrator listener on `node-pod` before the upgrade, and none after, on all four nodes; the single listening address is not the wildcard; and the published port still answers on loopback. The connection through the published port arrives on the `federation` network, which is where the guide says the alias lives when the federation overlay is in use.
- **What it does not show.** On `federation` and `node-edge` the same request also failed **before** the upgrade, so the change is on `node-pod` alone, and the probe cannot say whether the pod's namespace has any route to the other two networks. The probe was one `/healthz` request per network, from the host into the namespace, not a request made by the pod server's own process. Which address is the alias's address was read from the listening row and the network the connection arrived on; the alias lookup itself was not run on a host.
- **Layouts covered:** the federation overlay alone (the forum-tier node and the two-member node); the federation overlay with a local override that carries its own node `command` (the second node on the forum host); the federation overlay with the egress overlay (the multi-user node). **Not covered:** the base layout without the federation overlay (published port on `node-edge`), the pods-only profile, a node network with IPv6 (all four have it off), and a Compose older than 2.24.4.
- **Compose versions.** Read about four and a half hours before the upgrade (on 14 December), as the node account on each node: 5.6.1 (two-member node), 5.7.0 (multi-user node) and 5.8.1 (the two nodes on the forum host). All are well above the 2.24.4 floor for the federation overlay, so **the floor was never the limiting case**, and the federation overlay resolved on every node (`config -q` exit 0 on the three nodes run with plain `docker compose`; on the forum-tier node the wrapper's `node config` printed a configuration).
- **The local override.** On the second node on the forum host the node's `command` lives in a local override of the kind [`docs/memory-grants.md`](../../memory-grants.md) describes, which the release does not ship. The upgrade script copied it into the new release's deploy directory and changed `--listen 0.0.0.0:7460` to `--listen node-admin-listener:7460` in the copy (one line); **the script edits only the copy, so the old release keeps its file** (the old file was not read again afterwards), and a rollback is the old release with the old file. That copy-and-edit was done by the upgrade script written for this run, not by `stratum-instance`, and the rollback itself was not exercised.
- **The check before stopping.** On the three nodes not run through the wrapper, the script ran the release's own `admin_listener_problems` function over the resolved configuration before it stopped anything, and read the resolved `--listen` of the node service from the configuration (`node-admin-listener:7460` on all three, after the override edit on one). The function was silent on all three. **The `REFUSED` path was not exercised on a host:** no node had a bad configuration when the check ran, because the copy was edited first, and no refusal was provoked.

<a id="alpha27-not-run"></a>
## Not run on a host

- **`stratum-deploy`**, at all, and `stratum-host.sh node-daemon` (and its `load-image`), and stage S3.
- **The controller's refusals** for `HOST:PORT`: a name with no address, a name with more than one address, a non-loopback address without `--bind-private-network`. The name resolved to one address on each node; no refusal was provoked.
- **`STRATUM_ALLOW_ADMIN_LISTEN`**, and the `WARNING` and `REFUSED` lines of `stratum-instance` on a real instance file.
- **A rollback to alpha.26**, with or without the override copy.
- **The base layout without the federation overlay, the pods-only profile, IPv6 on a node network, and a Compose older than 2.24.4.**
- **`stratum-host.sh check`** at alpha.27, and the host services at alpha.27 (relay, egress proxy, hub, telemetry were left as they were).
- Anything arm64: all four nodes are x86-64.
- The items the [alpha.26 record](alpha26-host-run.md#alpha26-not-run) lists that this run did not touch: the memory script against a real member's database, `deploy/gcpu/`, the in-place restore of a live node, `stratum vault` at scale, a federated read or message, and the subscription rule with egress off.

<a id="alpha27-caveats"></a>
## Caveats

- One person ran and read everything; the figures come from captured command output, not from a second observer.
- The comparison of audit, member and installation counts is by the operator's own queries of each node's store and by the alpha.27 client. A change in a table the queries do not read would not be seen.
- The after-readings of the listener were taken about ten minutes after the upgrades. They say nothing about a longer time or about a restart.
- The probe tests one path (the pod server's namespace to the administrator port, by `/healthz`). It is not a scan of every process and network the node can reach.
