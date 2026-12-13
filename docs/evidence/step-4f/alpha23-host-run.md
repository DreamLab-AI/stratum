# `0.1.0-alpha.23` host run: one node upgraded and the checks (13 December 2026)

Two runs on 13 December 2026, UTC, by one person. **The first upgraded one node, the multi-user node, and ran the five checks below on it. A later run the same day upgraded the other three, so all four nodes now run `0.1.0-alpha.23`** (the [addendum](#alpha23-addendum) records it). The first-start fence, the replay check, the relay check and the host-script check were run on the multi-user node only; reuse of a worker at an attach was run on that node only. The other three were upgraded and read, not exercised with session requests. The first run left them alone because their host shell was not reachable in that session. This file is the record behind the host-status lines for the alpha.23 changes in the [README](../../../README.md#maturity), the [roadmap](../../design/roadmap.md) and the [upgrade guide](../../../deploy/README.md#what-has-not-been-run-on-a-host-alpha23).

As in the [alpha.22 record](alpha22-host-run.md), the values below are counts, modes, durations, status codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, member names and keys, container and operation identifiers, backup names and every hash. No secret was printed. Paths inside the node's volumes are written as `<state volume>/...`.

<a id="alpha23-setup"></a>
## What was run, and on what

The multi-user node runs two container daemons, one for the node project and one for the tenant project, both rootless Moby (Docker 29.9.2), on systemd 262 with cgroup v2, on a btrfs host. It was at `0.1.0-alpha.22` before the run. The shipped `stratum-host.sh` was checked against its real layout (eight workspace slots). Where a check needed a member, a throwaway member (called T, and U in one case) was invited, joined and removed again by the operator's own commands; both are gone and no real member's data was touched.

<a id="alpha23-upgrade"></a>
## The upgrade of the multi-user node from `0.1.0-alpha.22`

**The node was upgraded in place and nothing was rolled back or repaired.**

- **Images.** The seven targets (node, gate, signer, pod proxy, pod, runner and egress jobs) were built from the tag's source archive, whose checksum was compared and equals `git archive` of the tag, with `docker build`. Each build exited 0, and all seven took under two minutes in all, because the layers were cached from alpha.22. **This is the first build through the digest-pinned Dockerfile frontend** (`docker/dockerfile:1.29.0@sha256:...`): the frontend image was pulled by digest and the builds passed. The runner image was then loaded into the tenant daemon.
- **Order.** The runner first (recreated in 0.3 s, ready, and its node-match check true), then the node project: the egress-jobs, node and signer containers stopped in 0.1, 0.3 and 0.1 s, the state and keys volumes copied aside (187 MB), then `compose up -d` in 1.7 s, and `/readyz` answered 200 with version `0.1.0-alpha.23`. The schema did not change (10), and the public configuration hash is the same before and after.
- **Two long-lived workspace workers** (created on 11 December and kept through the alpha.20, alpha.21 and alpha.22 upgrades) have the same container identifiers, the same creation and start times and a restart count of 0 before the upgrade, after it and at the end of the run. **Neither member attached during the run** (their keys were not available), so the runner's reuse comparison (`reused: true`) was **not** exercised. What the run shows is that the upgrade itself touches no worker.
- **The pre-upgrade inspect** of those two workers, which an earlier runner release made with the same flags, read: `HostConfig.Tmpfs` of the workspace home at 2 GiB, `/run/tmux` at 16 MiB (`noexec`) and `/tmp` at 1 GiB, each `nosuid,nodev` and mode 0700 for the workspace user, and `HostConfig.Ulimits` of `[{"Name":"nofile","Hard":1048576,"Soft":1048576}]`. The runner's flags are `--workspace-home-bytes` 2 GiB, `--workspace-tmp-bytes` 16 GiB capped by `--max-tmp-bytes` 1 GiB, and `--workspace-nofile` 1048576. So **rootless Moby echoes the strings as the runner sent them**, and the `/tmp` size is the flag capped by the ceiling, equal to what the new runner would send: a worker made with this configuration would be kept, not recreated. That is a reading of the daemon's answer, not a run of the comparison.
- **The member's two armed scheduled installations** on this node were compared row by row before the upgrade, after it and at the end: no difference. The comparison's two controls, an altered row and a dropped row, were both detected.
- **The audit chain** held 23,212 rows before and 23,230 at the end, with 0 continuity breaks; the 18 new rows are the test members' lifecycle.
- **Host services** (the federation relay, the hub, the telemetry service, the egress proxy and the gateway) were all active at the end. The installed hub unit is byte-identical to the tag's `deploy/host/stratum-hub.service`, which carries `CAP_KILL` (it had been installed from main during the alpha.22 passes); the unit was therefore not changed by this run.

<a id="alpha23-checks"></a>
## Checks

| Check | Result | Finding of the review |
|---|---|---|
| 1. First start fenced through the real gate, and the gate passing `Retry-After` | PASS | 1 |
| 2. A captured request replayed across a controller restart | PASS | 1 |
| 3. Operation ids on `release-workspace` | PARTLY | 7 |
| 4. The federation relay against a real peer that never reads | PASS, and a documentation fault | 5 and 6 |
| 5. The host script with a real root, loop device and `mkfs.ext4` | PARTLY (the layout check, one slot, two refusals) | 2 and 3 |

<a id="alpha23-check1"></a>
### 1. The first-start fence through the real gate (finding 1): PASS

T was invited and joined on alpha.22 before the upgrade, with a key generated on the node (mode 0600). **On this node a new member's workspace cannot start** (their shared-memory directory does not exist), so T's attach is always answered 409 `workspace_unavailable`: on alpha.22 it was answered in 0.5 s. The session fence and the ceiling write come before that step in the handler, so T exercises them without any worker. The alpha.23 client was taken out of the built `stratum-node` image. Requests went client to a logging proxy on loopback to the real gate to the controller; the proxy records the status, the `Retry-After` and the error body, saves the request bytes (mode 0600) and never relays a WebSocket upgrade.

- The controller container started at 16:08:32.939. No `session-ceiling` file existed (a first alpha.23 start).
- At 16:08:41.066 the attach was answered **503 `busy` with `Retry-After: 53`** and the message "the node has only just started; sign the request again in a moment". **So the gate passes the controller's 503 and its `Retry-After` through unchanged.**
- The client printed "the node has only just started; waiting for it, then trying again", waited 30 s (its cap), signed afresh, and at 16:09:11.068 got 503 with `Retry-After: 23`. It waited 23 s and at 16:09:34.491 the request was **accepted by the fence** (and then answered 409 `workspace_unavailable`, as always for T). The total was 53.4 s, and the fence lapsed 61.6 s after the container started (start time plus 60 s, as documented). The client's exit code was 39, the workspace refusal, not a fence error.
- After the accepted request `<state volume>/state/session-ceiling` exists: a regular file, mode 0600, owned by the controller's user, 11 bytes (a decimal number and a newline), and its value is the request's signed time rounded up to 10 s.

<a id="alpha23-check2"></a>
### 2. A captured request replayed across a controller restart (finding 1): PASS

- At 16:09:55.186 a fresh attach by T through the proxy was accepted (409 for the workspace, as always). The ceiling file rose to the next 10 s boundary, 5 s ahead of the clock.
- At 16:09:55.208 **the byte-identical request again, same controller process, was refused 401 `unauthorized`, "this signed request has already been used"** (the in-memory replay set).
- The controller container was restarted (`docker restart`) and was ready again after 1.1 s. The ceiling file was unchanged.
- At 16:09:56.341 **the byte-identical request again, after the restart, was refused 503 `busy` with `Retry-After: 6`.** On alpha.22 this request would have been accepted again, because the replay set is memory only: that was the finding.
- At 16:09:56.360 a fresh attach at once after the restart got 503 with `Retry-After: 5`. The client waited 5.0 s, signed afresh and was accepted at 16:10:01.376. So a correctly clocked member waited 5 s (documented: at most about 10 s).
- At 16:10:01.399 the old captured request once more: **still 503, with `Retry-After: 6`.** Observation: a replayed request whose signed time is at or below the ceiling is answered 503 with a `Retry-After` for as long as its signature is otherwise valid, although waiting cannot make that same request succeed. A client must sign afresh, which the message says.
- The controller's log shows each status in order (503, 503, 409, 409, 401, 503, 503, 409, 503) and no warning about the ceiling file.

**Not run:** the 500 when the state volume cannot be written; a damaged or deleted file; a real clock step; a real stream (101) replay (T never gets a ticket); a restored backup.

<a id="alpha23-check3"></a>
### 3. Operation ids on `release-workspace` (finding 7): PARTLY

- T was suspended and removed (`--no-archive`), then `member release-workspace` ran under an explicit operation id X: "released and wiped slot3: 0 entries removed", exit 0, the slot free.
- **The identical request again under X returned the stored answer** (the same text, exit 0, HTTP 200), with the slot still free. This is the first showing on a host of an identical-body replay of a finished release returning the stored answer.
- **The generation binding itself** (an old id presented after the same key rejoined, which should be 409) **could not be run**: a removed key cannot be invited again until its pod data is purged (`pod_data_present`), and the purge grace period had a month to run. It stays covered by the two `e3b_29` tests only.
- `wipe-workspace` under X for the removed, slot-less T was refused 409 "the member has no workspace slot that waits for a wipe". That is a different refusal and shows nothing about the binding.

<a id="alpha23-check4"></a>
### 4. The federation relay against a real peer that never reads (findings 5 and 6): PASS, and a documentation fault

**Fault found: the federation relay is a separate host binary, `stratum-relay` (the `[[bin]]` of `stratum-federation`), and the upgrade guide never named it.** The alpha.23 section said "No host binary changes", which is wrong for the relay: its source changed in alpha.22 (the handshake, idle, connection and subscription limits) and again in alpha.23 (#85). On this node the installed relay binary dated from alpha.6 and had run unchanged since 8 December, through every upgrade, so **none of the relay limits of alpha.22 or alpha.23 was in effect on it.** There is also no shipped unit file for it: the node runs a hand-made unit. The guide now names the binary, its build command and the fact that there is no shipped unit (see [the guide](../../../deploy/README.md#upgrading-from-010-alpha22)).

The test used throwaway relay instances on loopback with a throwaway certificate, as the service user. A Python TLS 1.3 peer completed the WebSocket handshake, then sent pings (125-byte payload) as fast as it could and never read.

- **The installed (old) binary:** the peer's writes stalled after 1.7 s (88,400 pings sent: the relay had stopped reading), and the peer was **still connected after 45 s**, when the test stopped. The relay never gave up.
- **The alpha.23 binary** (a static musl build of the tag): the writes stalled after 1.1 s (89,600 pings), and **the relay dropped the connection 10.1 s after the start, 9.0 s after the stall** (a connection reset). The file descriptors were back at the starting count.
- **The replacement.** The installed binary was then replaced by the alpha.23 build (the old one kept beside it) and the unit restarted. **The node's own subscription and three other peer connections, four in all, were back within 2 s.** The controller logged one "federation subscription error; reconnecting" at the restart and then "federation relay subscription connected".
- **Cross-version observation.** With the alpha.23 controller and the old relay, the controller logged `federation subscription error; reconnecting ... relay operation timed out` exactly 360 s after its subscription began, and reconnected 2 s later. The alpha.23 client ends a subscription to a relay that is silent for 360 s, and a relay older than alpha.22 sends no pings. **So an upgraded controller on an un-upgraded relay reconnects every six minutes while no federation traffic flows**, and each reconnect replays the relay's stored history. With the alpha.23 relay in place (subscription connected at 16:17:12) the controller logged no subscription error, no reconnect and no warning at all in the following 412 s (checked at 16:24:04), and the relay unit had 0 restarts and logged nothing. The 360 s timeout therefore came from the old relay's silence and stopped with the new binary, which pings.

**Not run:** the history replay in steps of 32 and its deadline, eviction during a paused replay, the client side's write bounds, and the connection cap of the new binary.

<a id="alpha23-check5"></a>
### 5. The host script with a real root, loop device and `mkfs.ext4` (findings 2 and 3): PARTLY

- **`stratum-host.sh check` of the tag against the node's real layout** (eight slots, the slot directory on btrfs with copy-on-write off): **item 7 passed**. The new owner, mode and ancestor rules refuse nothing on this node. Item 5 reported FAIL only because the two installer inputs and their checksums were not passed to `check`.
- **`add-slots` for a throwaway project** with its own state directory, slot directory and workspace root, with one slot of 64 MiB: the slot directory was created root-owned at mode 0700. **It took three attempts** (the file grew 67,108,864, then 78,897,152, then 80,142,336 bytes, each attempt a new exclusive image made with `fallocate` and `mkfs.ext4`). The final image is mode 0600, root-owned, with one link, and **no temporary file was left in the slot directory.** It was mounted by its systemd mount unit on a loop device as ext4 `rw,nosuid,nodev,noexec`, with the mount root owned by the tenant's mapped user at mode 0700, and `check` then reported the slot healthy.
- **Two refusals.** With the slot directory changed to mode 0770, `add-slots` stopped with "is writable by group or others (mode 770); a non-root user could race the creation of a slot image there", exit 1, and made nothing. With a symbolic link planted at `slot1.img` pointing at a canary file, `add-slots` stopped ("existing slot unhealthy: slot1: image ... missing"), exit 1, and **the canary file was untouched.** The message calls a symbolic link "missing", which is imprecise.
- The first attempt of the test failed for a reason of the test's own: the throwaway parent directory was mode 0700, and the script correctly stopped with "the tenant daemon user cannot traverse <workspace root>" before making any image.
- The throwaway slot was removed with `remove-slots --slot slot0` (unit, image and mount point gone; `undo` was never run). **The real project's state file checksum and its loop device count (8) were the same before and after.**

**Not run:** the race itself against a live attacker; the ancestor rule against a layout it refuses; a real ACL case; and the staged installer inputs (`--rootless-extras`, `--slirp4netns`) with a real tenant daemon install.

<a id="alpha23-findings"></a>
## Findings

- **The upgrade guide never named the federation relay binary.** Described under check 4 above. On a node that has not replaced `stratum-relay`, none of the relay's limits from alpha.22 or alpha.23 is in effect. Corrected in the guide's alpha.22 and alpha.23 sections.
- **A replayed request keeps getting 503 with a `Retry-After`** (check 2): for as long as its signature is otherwise valid, although waiting cannot make that same request succeed. The message tells the client to sign afresh, and the alpha.23 client does. Whether another client would retry the same bytes was not tested.
- **A suspension is reported `enforcing` for about five minutes after a controller restart, although the gate is already enforcing it** ([issue #89](https://github.com/DreamLab-AI/stratum/issues/89)). T was suspended 87 s after a controller restart with `--wait=30`: "still enforcing after 30 s: the gate has not yet confirmed it" (exit 8), although the controller had logged "suspended member's work stopped" 0.1 s after the suspension. A second throwaway member, U, was suspended 173 s after the restart with `--wait=120` and was still `enforcing` after 120.1 s, **yet U's write through the gate at that moment was refused 403 `suspended_requester`.** U was resumed and suspended again 312 s after the restart (the default wait is 330 s), and the second suspension read `enforced` after 18.1 s. The directory code and the gate are unchanged from alpha.22, so this is not new in alpha.23. Whether the delay is intended was not determined: the module's documentation says a suspension is `enforcing` after a restart "until the gate polls in the new epoch or the fallback passes", and the gate evidently had polled. The effect is conservative reporting: `member suspend --wait` with a short wait fails, and anything that waits for `enforced` waits up to about 310 s after a restart. Both members were removed afterwards.
- **At start the controller subscribes to the federation relay before the signer answers, and rejects what arrives meanwhile** ([issue #90](https://github.com/DreamLab-AI/stratum/issues/90)). In the first 80 ms after the alpha.23 controller started with the whole project (the signer starting at the same moment), it logged `signer unreachable at start; serving degraded until it answers`, three key-sync retries, and "application keys settled" 0.5 s after the start. In that window there were 93 lines `rejected unverifiable inbound federation gift wrap` with the error `signer administration call failed: signer socket i/o failed`: the relay's stored history, replayed at subscribe. No such line appeared after the later controller-only restart (the signer already up) or after the two reconnects. The rejections were not audited (the audit chain grew only by the test members' rows). Whether an event rejected this way is processed at a later replay was not tested. The start order is the same at alpha.22, so this predates alpha.23.

<a id="alpha23-did-not-verify"></a>
## What this run did not verify

- **Within the first run alone** (the addendum below ran some of these later): worker reuse through a member's attach and the runner's terminal relay with a real container, because no member with a running worker attached in that run.
- **A rootful host** and **the Podman compatibility API**, so the worker reuse comparison's assumption about it stands unchecked.
- **The enforcement rescan against a store that fails** (finding 4).
- **The generation binding of operation ids** (finding 7), described under check 3. Only the identical-body replay of a finished release was run.
- **The 500 on an unwritable state volume, a damaged or deleted ceiling file, a clock step and a restore**, and **a real stream replay** (finding 1).
- **The federation replay in steps, eviction during replay, the client's write bounds and the new relay's connection cap** (findings 5 and 6). What was run is the non-reading peer, one connection at a time.
- **The staged installer inputs, a real ACL case and the ancestor refusal on a real layout** (findings 2 and 3). The race against a live attacker was not run.
- **Whether the gate's pass-through of `Retry-After` holds on any other node**, and the alpha.23 client's wait through a gate with a different clock offset: it ran once, on the multi-user node, with a correctly clocked client.
- **The causes of the two observations above** (issues #89 and #90): both were seen once, and neither was traced in the code.

<a id="alpha23-addendum"></a>
## Addendum: the other three nodes, later on 13 December 2026

The host shell for the main node returned, and the three nodes still on `0.1.0-alpha.22` were upgraded, so **all four nodes run `0.1.0-alpha.23`.** They are called here the **main node** (two assigned slots, one running operator worker and one exited worker), the **forum node** and the **edge node** (these two share one host, and neither has a workspace worker). Nothing here changes what the five checks above show.

**Before any change (a read-only inspect).** Both alpha.22 workers on the main node showed `HostConfig.Ulimits` `nofile` soft and hard 1048576 and the three tmpfs strings as sent, with `/tmp` at `size=17179869184` under a runner started with `--max-tmp-bytes 17179869184` and with no `--workspace-tmp-bytes` or `--workspace-nofile` argument, so the open-file limit is not compared there. The edge and forum runners carry `--max-tmp-bytes 1073741824`. The compose files differ from alpha.22 only in the image tags, and `stratum-instance` is byte-identical in alpha.22 and alpha.23.

**Builds on two more hosts.** The images were built from the tag's tarball (checksum compared), so through the digest-pinned Dockerfile frontend, with `docker build`. On the main node's host six targets (node, gate, signer, pod proxy, pod and runner) were built in 2 min 37 s in the node user's rootless daemon, each exit 0, and the runner image was copied to the tenant daemon. On the host the forum and edge nodes share, the same six targets each exited 0 in about 5 minutes. The builds succeeded with the tag's `# syntax=` line in place; **the pull of the frontend image itself was not separately observed on these two hosts.** With the multi-user node's host, the tag has been built on three hosts.

**The three upgrades.** On each, the runner was recreated first and the node project second, with the state and keys volumes copied aside while the node and signer were stopped.

| Node | Runner recreate | Node stop, signer stop | `up -d` | After |
|---|---|---|---|---|
| Forum | 0.8 s | 0.6 s, 0.1 s (both exit 0) | 3.0 s | `/readyz` 200 at alpha.23; the runner's `node_matches` and `reachable` true; schema 10; members by state and both slots identical before and after; audit 75 rows with the same tail hash and 0 continuity breaks; `stratum-instance check` passed with the installed wrapper kept |
| Edge | 0.6 s | 0.6 s, 0.1 s | 2.6 s | `/readyz` 200 at alpha.23; schema 10; audit 1,059 rows, the same tail hash before and after, 0 breaks |
| Main | 0.9 s | 0.4 s, 0.1 s | 2.5 s | `/readyz` 200 at alpha.23; schema 10; slot table identical; audit 1,635 rows, the same tail hash, 0 breaks |

**On the main node the running alpha.22 worker kept its container identifier and start time (it had started four days earlier) through both recreations, and the exited worker was left exited.** No member attached on that node afterwards (its two members are real), so reuse at an attach was not exercised there. A signed `status` from the alpha.23 client then read `status ready`, with `version` and `build.version` of `0.1.0-alpha.23` and the pod, proxy, runner and signer reachable, on all four nodes.

**Worker reuse at an attach, on the multi-user node** (the item the first run could not do). A long-standing test member whose worker had been made under alpha.22 two days earlier attached with the alpha.23 client through the gate. The attach was accepted and the shell prompt carried the existing container's identifier as its host name. Before and after, the container identifier, `Created` and `StartedAt` were the same, and the alpha.23 runner logged no "workspace worker started" line and no difference warning in the window (0 matching lines). **The `reused` field itself was not read:** it is on the runner's socket only (controller to runner) and is in no API answer, CLI output or log. The evidence is the unchanged container plus the absent start line. The other member's worker on that node was also unchanged.

**The terminal relay with a real container at alpha.23, the ordinary path only.** In a second attach by the same member, typed input reached the shell and its echo came back through the controller and the runner's relay (the typed marker was seen in the output). The session was idle for over three minutes in the first attach without being dropped. **Not run:** a stalled pseudo-terminal, a split frame header, and a revocation during a blocked write. A note for whoever tries: inside the worker the attach runs `tmux attach`, and a tmux client always reads its terminal, so a program that ignores its input does not stall the exec's pseudo-terminal. The stall would have to be produced another way.

**Still not run on any host after this addendum:**

- worker recreation on a real drift (a tmpfs or open-file difference);
- the stalled-terminal and blocked-write bounds;
- the enforcement rescan;
- operation ids across a membership generation;
- the 500 on an unwritable state volume, and a damaged `session-ceiling` file;
- the first-start fence and the replay check on the three later nodes (no session request was made on them: no throwaway member was created there);
- the hub unit installed from the tag on a host other than the multi-user node;
- `stratum-host.sh check` item 7 against the three later nodes' slot layouts.
