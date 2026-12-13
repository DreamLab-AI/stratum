# `0.1.0-alpha.22` host run: the upgrade of four nodes and the checks (12 and 13 December 2026)

One run on 12 December 2026, UTC (the last check, the repeat of the attach replay, ran just after midnight on 13 December), by one person with scripts written for the day. It upgraded four nodes in place from `0.1.0-alpha.21` to `0.1.0-alpha.22`, moved the host services that were already installed where the operator allowed it, and ran the checks of the release's changes that the nodes allowed. This file is the record behind the host-status lines for the alpha.22 changes in the [README](../../../README.md#maturity) and the [roadmap](../../design/roadmap.md). A [second pass on 13 December](#alpha22-pass2) ran most of what the first left out.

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

### Not run in the first pass, with the reason

The [second pass](#alpha22-pass2) ran the first, second and fourth rows in part; each row says how far.

| Check | Why |
|---|---|
| Operation id bound to the member (reuse of a finished id for another member's slot answers 409) | no removed member holds a slot on a node where the check was allowed, and `release-workspace` for one that holds none answers `conflict: the member holds no workspace slot to release` (exit 14) before any operation is recorded, so no finished operation existed to reuse. **Run in the second pass** |
| The cgroup read-back on a newly created worker | no node offered a member who could create a worker without breaking a rule: the multi-user node's one member without a worker is refused first (`workspace_unavailable`: the model gateway has no socket directory for that member); the forum and public nodes have no usable member key; the acceptance node's workers must not be recreated. **Run in the second pass** |
| `egress install` and `egress check` (the `stratum-egress` account) | the installed egress units are hand-made and predate the template; the dry run for the forum instance **refuses at its first precondition** (the instance's configured socket is not the template's), exit 2, changing nothing |
| A connection over a cap (relay 512 streams, hub caps, idle limits) | nothing cheap that does not disturb a node's members. **The egress proxy's connection cap was run in the second pass**; the relay's and hub's caps and every idle limit were not |

<a id="alpha22-pass2"></a>
## Second pass, 13 December

A second run, in the early hours of 13 December 2026 (UTC), by one person with scripts written for it, on nodes already at `0.1.0-alpha.22`. Nothing was upgraded. It ran on the **public node** (no active member and a free slot; the other node on the forum node's host), the forum host's egress proxy, and the multi-user node's telemetry service. On the public node it made **two throwaway test members, one after the other** (the node has one workspace slot), used them, removed them and released their slot. The same privacy rule holds as above: counts, modes, status codes and refusal reasons only, no names, identifiers or hashes, and no secret printed.

### The public node, before and after

| Node | Schema | `public_config_hash` | Audit tail | Continuity breaks | Peers trusted both ways | Members | Workspace |
|---|---|---|---|---|---|---|---|
| Public node, before | 10 | baseline | tail at the start | 0 | 3 | 8 removed, none active | one slot, free, no worker |
| Public node, after | 10 | equal to the baseline | +30 | 0 | 3 | 10 removed, none active | one slot, free, no worker |

- **Two members were added for the run and removed again**: the node ends with no active member and the same installations. Nothing of the forum node was touched (its two outstanding invitations are still issued, all five containers kept their start times).
- **The audit grew by 30 records, every one read by action name and every one a consequence of this pass**: per throwaway member a reservation, provisioning, activation, suspension and removal, an invitation issued, a workspace reservation, assignment, release and wipe (begun and done), and four configuration applies with their activations. No federation record was among them, unlike the first pass.
- **Invitations were switched on for each invitation and off again.** The public configuration hash while they were on differed from the baseline and was equal to it after each switch back. The checksum of `config show` did **not** return to its baseline as printed: it includes a revision counter that every apply advances (four applies). With that one line set back to the baseline's revision the checksum equals the baseline's, so nothing else in the file changed (shown by substitution; the baseline text itself was not kept).
- The node had the workspace image the runner is configured with (the id matches the runner's argument), the runner has **no model gateway directory**, so the refusal the multi-user node gave one member did not arise here.

### Checks

| Check | Result | Evidence |
|---|---|---|
| The runner's cgroup read-back on a newly created worker | PASS (limits applied); the refusal path not run | the first attach of a throwaway member created the worker in under a second and was answered 200. `docker inspect`: memory 4 GiB with swap equal to memory (no swap), 512 pids, 4 CPUs, the runner's ceilings. Read from the container's own cgroup on the host: `memory.max` 4 GiB, `memory.swap.max` 0, `pids.max` 512, `cpu.max` four CPUs. **The runner logs nothing for a successful read-back**: its log held two lines (slot reserved, worker started) and no warning, and the code warns only when the limit files do not match or cannot be read, then removes the worker and refuses with `limits`. So the read-back is shown by the worker being kept and the attach answered, by the absence of the warning, and by the independent reading of the four files. **The `limits` refusal was not run**: this daemon delegates the cpu, memory and pids controllers |
| Replay of a captured **stream** request | PASS | with the recording-proxy method of the first pass, one signed stream request was forwarded (101) and the connection closed at once; the byte-identical request sent again 66 ms later got **401, `unauthorized`, "this signed request has already been used"**, the replay set's own message and not the missing-ticket message (the ticket had been used too, but the replay check comes first). The node log shows 101 then 401 for the stream route. The stream stayed open about 35 ms, on the throwaway member's own session |
| A replayed attach request costs no ticket | PASS | one attach request sent, then sent again byte for byte: 200, then 401 "already used". Over the run six attach requests were sent and the node logged **five** "issued workspace attach ticket" lines (five 200s, one 401) |
| The per-member ticket limit | PASS as the code and guide describe it (an eviction, not a refusal); the 429 **not run** | five attach requests by one member within a second were all answered 200. A fresh signed stream request carrying the **first** ticket then got 401 "attach ticket is missing, expired, or already used", and a captured stream request of the second attach, with its own ticket, was accepted (101). Only the first ticket was refused and the second and fifth accepted; the third and fourth were not presented. Per the code, a member holds four live tickets and the oldest is evicted. A ticket lives 30 seconds. The 429 `rate_limited` answer is the case where the whole table of 256 tickets is full of other members' tickets (or the replay set of 8192 request ids is full), which needs far more members than the node has; it was not produced |
| The operation id bound to a member (one slot, two members in turn) | PASS | member A removed (after suspension; the worker was gone and the slot still assigned to A), then `release-workspace` with an explicit operation id: exit 0, slot wiped and freed. The same request again: the identical answer, no new audit record. Member B then took the freed slot (a worker was made), was suspended and removed (worker gone, slot still assigned to B). **`release-workspace` for B with A's finished operation id answered 409, `conflict: operation id was used for a different request`, exit 14**, in text and JSON (the same message the generic stored-operation check gave at alpha.21; the request was identical except for the member, and B did not receive A's stored answer); nothing was recorded (the audit tail was the same before and after) and B's slot stayed assigned to B. B's worker had already been removed by the suspension, so "worker untouched" reduces to: no container before, none after. B's slot was then released under its own operation id. The same binding in `wipe-workspace` was not run |
| The egress proxy's connection cap (the forum host's proxy; no worker on the forum node's runner) | **FAIL on the installed unit**, PASS on a throwaway with the template's descriptor limit, then **PASS on the real unit after the fix** (see below) | the forum host's own proxy is a hand-made unit with a soft descriptor limit of **1024**. 1100 connections opened in 0.01 s: its descriptors peaked at 1024, **no connection got a 503 and none got any answer**, and its journal repeated "accept failed; retrying … No file descriptors available". The cap of 1024 connections cannot be reached before the process runs out of descriptors. After the connections closed, the proxy answered a CONNECT to a host off its allowlist with 403, descriptors back to ten, same process, no restart. A throwaway instance of the same binary, run for the test as a transient unit with `LimitNOFILE=4096` (the value the release's unit template sets; the template itself was not run): 1100 connections, **76 answered 503 "egress proxy is at its connection limit"** (exactly the excess over 1024), 1024 held, the journal said "at its connection cap", and after closing all a CONNECT off the allowlist got 403. The throwaway was stopped and removed. **Hand-made egress units need `LimitNOFILE=4096`** (the fix and the re-run are below); the idle timeout (900 s) was not run. A throwaway member's worker was running on the other node's runner on the same host during the burst; that runner is given no egress socket, so it could not reach the proxy. Nothing was proxied: every request named a host that is refused |
| The hardened telemetry unit (multi-user node) | PASS | the alpha.22 unit from the tag replaced the old one (old kept beside it); `systemd-analyze verify` exit 0; daemon-reload and restart; active, still running as the same unprivileged account the drop-in names, with the new lines in effect (core files off, `RestrictSUIDSGID`, `LockPersonality`, `ProtectKernelModules`, `ProtectKernelLogs`, plus the old `NoNewPrivileges`, `ProtectSystem=full`, `PrivateTmp`). **No `EPERM` or permission line in the journal or kernel log** over a 125-second watch and again four minutes later. It wrote what it wrote before: its own snapshot file rewritten twice, the peer's snapshot file updated, and the probe's slot recording kept its 150-second cadence (it grew after the restart, with a record dated after the restart). Two history files appeared around the restart; one was created 0.4 s before it, by the previous process, and why was not determined. The armed schedules were compared before and after: **no difference**, both controls detected; worker rows, slot owners and the schema equal. The audit gained five federation records (one queued, one delivered, three received) in that window; the unit asked its peer for telemetry straight after the restart, so they may come from this check, which was not tested. Hub and egress units on that host untouched. The new unit stays installed |

### The descriptor-limit fix and the re-run

Later the same morning the two hand-made egress proxy units the operator may change each got a drop-in setting `LimitNOFILE=4096`, with a reload and one restart. Nothing else in either unit changed.

| Host | Result | Evidence |
|---|---|---|
| The forum node's host (no worker on its runner) | **PASS** | before: soft limit 1024, running as the unprivileged account, socket mode 666. After the restart: soft limit 4096, the same account, the same socket path, owner and mode, active with no further restart. A CONNECT to a host off the allowlist got 403. **The burst was repeated on the real unit: 1100 connections, 76 answered 503 "egress proxy is at its connection limit" (exactly the excess over 1024), 1024 held, and the proxy recovered** (a CONNECT off the allowlist then got 403, descriptors back to ten, same process). The journal held 76 "at its connection cap" lines and **no "No file descriptors available" line** |
| The multi-user node's host (two members' workers use this proxy) | **PASS** (the limit and the restart); the burst was **not run** | before: soft limit 2048, **no tunnel open** (no established TCP connection owned by the proxy), ten descriptors. After the restart: soft limit 4096 and hard limit 4096 read from the process, the same unprivileged account, the same socket path, owner and mode, a 403 for a host off the allowlist, no permission error and no "No file descriptors" line in its journal, and no kernel or audit denial. **Both workers still saw the socket**: each mounts the socket's directory and an in-container test found a socket at the same path after the restart. The address variable the node and the egress service carry was the same before and after (compared as a hash). The armed schedules were compared before and after: **no difference**, both controls detected; worker rows, slot owners, audit tail and schema equal. No burst was run here, because members' workers use this proxy |

- **Why 1024 was not enough, and why 2048 is not either.** A tunnel holds two descriptors, one for the member's side and one for the upstream side (the code copies between two sockets), so a full 1024 tunnels need about 2048 plus the listener and a few others. The burst opened connections that sent nothing, so it showed the one-descriptor case only; the two-descriptor figure comes from reading the code and was **not measured with open tunnels**. A unit whose limit is at or below about 2100 can therefore fail with accept errors before it answers 503. The multi-user node's old limit of 2048 sat just under that line; 4096 clears it.
- **The acceptance node's proxy unit was not touched.** If it is a hand-made unit it needs the same drop-in.
- The proxy's idle timeout, the relay's and the hub's caps and the `stratum-egress` account remain not run.

### What the second pass leaves open

- **The `limits` refusal** on a daemon without cgroup delegation.
- **The 429 `rate_limited` answer** to a full ticket table or replay set.
- **The relay's and the hub's connection caps, and every idle limit** (the proxy's idle timeout, the relay's, the hub's).
- **The operation id bound to a member in `wipe-workspace`.**

## What this run did not verify

- **The 429 `rate_limited` answer to a full ticket table.** (The second pass showed that a replay costs no ticket, that a fifth ticket evicts the oldest, and that a replayed stream request gets the single-use message.)
- **The runner's `limits` refusal** on a daemon without delegation (the read-back itself was shown in the second pass), and **the acceptance node's worker at its member's next attach** (predicted from the code: kept).
- **The operation id bound to a member in the wipe command** (shown for `release-workspace` in the second pass).
- **The egress proxy's idle timeout**, the relay's and hub's caps, and the proxy as the `stratum-egress` account. (The proxy's connection cap was run in the second pass: it failed to answer 503 on a hand-made unit with a 1024 descriptor limit, and answered 503 to exactly the excess after the limit was raised to 4096 on the forum node's host. The burst was not run on the multi-user node's host.)
- **The alpha.22 hardened unit for the hub.** The multi-user node runs the new hub binary on its old unit file. (The hardened telemetry unit ran in the second pass.)
- **A member's workspace reaching an MCP server through the replaced hub**; only the hub's socket was read, as the host's superuser.
- **Workspace egress end to end** after the proxy swap.
- **The slim harness image in a workspace** (tabs, `agy mcp list`).
- **The host services on the acceptance node** and **a rootful host**.
- **The cause of the audit records** beyond their action name, and **the audit chain by re-hashing**.
