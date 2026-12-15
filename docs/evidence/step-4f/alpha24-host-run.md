# `0.1.0-alpha.24` host run: the upgrade and the checks (13 December 2026)

One run on 13 December 2026, UTC, by one person, after the `0.1.0-alpha.24` tag. **It upgraded the multi-user node, and ran the alpha.24 checks on a throwaway second node beside it. The other three nodes were then upgraded in place and read, so all four nodes now run `0.1.0-alpha.24`** (the [addendum](#alpha24-addendum) records it). Earlier the same day, six checks of `0.1.0-alpha.23` had been run on a throwaway node on the same host; they led to this release and are recorded [below](#alpha24-a23-checks) because no public record held them. This file is the record behind the host-status lines for the alpha.24 changes in the [README](../../../README.md#maturity), the [roadmap](../../design/roadmap.md) and the [upgrade guide](../../../deploy/README.md#what-has-been-run-on-a-host-alpha24-and-what-has-not).

As in the [alpha.23 record](alpha23-host-run.md), the values below are counts, modes, durations, status codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, member names and keys, container and operation identifiers, backup names and every hash. No secret was printed.

**How to read the results.** Each check says PASS, PARTLY or NOT RUN. Where a result rests on a log line or on the code and was not seen on a host, the text says so. **Every check ran on a throwaway instance on a real host unless the text says it ran on the real node.** The real node was only upgraded and read.

<a id="alpha24-setup"></a>
## What was run, and on what

The multi-user node runs two container daemons, one for the node project and one for the tenant project, both rootless Moby, on systemd with cgroup v2. It was at `0.1.0-alpha.23` before the run. The checks of this section were run on a **throwaway second node** beside the real one: its own Compose projects (the node project given a federation CA file but no peers and no relay), loopback ports, volumes, bridges, slot directory and host-script state, two workspace slots of 64.5 MiB, the same alpha.24 images and release tree, and the alpha.24 client taken out of the node image. It shared the node daemon user and the tenant daemon with the real node. Throwaway members were created on it, and the whole store was deleted with its volume. The throwaway node was removed completely (containers, volumes, networks, slots, units, keys and files: none left, and the real node's own never-started container was not touched).

The real node's workers, its two scheduled installations and its audit chain were compared before, during and after: no difference, at every comparison (the comparison's two controls, an altered row and a dropped row, were detected each time).

<a id="alpha24-upgrade"></a>
## The upgrade of the multi-user node from `0.1.0-alpha.23`

**The node was upgraded in place and nothing was rolled back or repaired.**

- **Images.** The seven targets were built from the tag's source archive (checksum compared), runner image then loaded into the tenant daemon. **The first build attempt built nothing**: the tag's archive has a top-level directory (`stratum-<version>/`) that alpha.23's had not, so the build script did not find `deploy/` where it looked. Extracting with `--strip-components=1` fixed it, and the second run built all seven with exit 0. Anyone scripting this from the archive should expect the prefix.
- **Order.** The runner first (recreated in 0.3 s, ready, its node-match check true), then the node project: the egress-jobs, node and signer containers stopped in 0.1 to 0.3 s each, the state and keys volumes copied aside (187 MB), `compose up -d` in 1.6 s, and `/readyz` answered 200 with version `0.1.0-alpha.24`. The gate was at alpha.24 before any alpha.24 client was used. The schema stayed at 10.
- **The two long-lived workers** (made on 11 December) kept their container identifiers and start times through the runner's recreate, the node's, and the whole run. The two armed scheduled installations were unchanged at every comparison. **The audit chain** held 23,230 rows before and after, with the same tail hash and 0 continuity breaks.
- **The egress proxy** is the one locking host service that runs as a unit on this node. `systemctl restart` (which stops the old process first) left one process, a new socket, the lock file beside it (empty, mode 0600, owned by the service's account), and a host off the allowlist still refused with 403, as before. Workers mount the proxy's directory, so the new socket was visible to them. The hub and the telemetry service were not replaced: no source of either changed between the tags.
- **The federation relay was moved to the shipped unit.** The node had run the relay from its own unit as the node's account, with the certificate under that account's home. It now runs `deploy/host/stratum-relay.service` as a dedicated system account, with the certificate and key copied to `/etc/stratum/relay/` and the same listen address in `/etc/stratum/relay.env`. The new relay listened 0.25 s after the restart, all four peers reconnected within 2 s, and the node's own controller resubscribed (a TLS 1.3 handshake with a hybrid key exchange). **No message round trip was shown.** The old unit, binary, certificate and key were kept, unloadable or untouched, for a rollback.
- **The live controller logged no start wait.** Its signer started 0.66 s before it and answered at the first check, so the wait returned at once without a line (the code logs only a wait that has to wait).

<a id="alpha24-checks"></a>
## Checks of `0.1.0-alpha.24`

| Check | Result | Ran on |
|---|---|---|
| 1. `reused` in the attach answer (PM31) | PASS on the throwaway; **NOT RUN** with a real member's worker | throwaway |
| 2. Suspension wait after a restart (#89) | PASS | throwaway |
| 3. Federation start order and held wraps (#90) | **PARTLY**: start order PASS; **held-wrap half NOT RUN** | throwaway |
| 4. One instance per socket (#93) | PASS, with a documentation fault | transient units, throwaway sockets |
| 5. `check` item 10 (the relay) | PASS | real release tree, read-only |
| 6. The gate's reset of a stalled client | **PARTLY**: the gate's side PASS; **the client's connection NOT reset on a rootless deployment** | throwaway |
| 7. A session ceiling far ahead of the clock | PASS, with a client-side finding | throwaway |

<a id="alpha24-check1"></a>
### 1. `reused` through the alpha.24 client (PM31): PASS on the throwaway

`stratum attach` was run by a throwaway member, and its standard error read through the alpha.24 client:

1. First attach: `workspace worker: new (started or replaced for this attach)`.
2. Second attach: `workspace worker: reused` (same container).
3. Only the worker's `/tmp` size changed in the runner's flags (32 MiB to 64 MiB) and the runner recreated: the next attach printed `new` again, in a **new container** whose `/tmp` read the new size, with the runner's warning `workspace worker differs from the configuration; recreating it` and `drifted=["tmpfs"]`.
4. The attach after that: `reused`, the same new container.

**So `reused` was read through the client on a host: new, reused, new after a drift, reused.** A fifth attach with `--json` also printed `reused` on standard error; the JSON key on standard output was not captured, so it is not claimed. **NOT RUN:** the same with a real member's worker on the real node (no key for that member was available, and attaching to real workers was out of scope). The first attempt hit the controller's 60 s start fence after a configuration restart and made no worker; it was rerun after the fence.

<a id="alpha24-check2"></a>
### 2. The suspension wait after a restart (#89): PASS

A throwaway member with a running worker; the throwaway controller restarted (`/readyz` `degraded` at first); one second later `member suspend --wait=60` ran out with exit 8 and a message that names the proxy's 310 s window: "the gate and the pod proxy have not both confirmed it (after a controller restart the proxy's confirmation counts only from 310 s after the start, so this can take up to about 310 s after a restart even when the gate already refuses the member)". In a second run (restart, then `--wait=30`) the message also said "the member's work has not yet been confirmed stopped", naming the work part. `member show` every 15 s read `enforcing` at 301 s after the restart and `enforced` at the 316 s read, so between 301 and 316 s, and the member's worker was gone. A second suspend of the same member answered `conflict: member is suspended` (exit 14).

<a id="alpha24-check3"></a>
### 3. Federation start order and held wraps (#90): PARTLY

- **Start order: PASS.** With the signer stopped and the controller restarted, the controller logged `signer unreachable at start; serving degraded until it answers` and 3 ms later `federation subscriptions wait for the signer to answer before they start` (limit 60 s); the container did not restart. With the signer kept down, `the signer has not answered; starting federation subscriptions anyway` came exactly 60.0 s after the wait line. With the signer started 20 s after the controller, `the signer answered; starting federation subscriptions` came 11 s later.
- **Observation (low severity, [issue #104](https://github.com/DreamLab-AI/stratum/issues/104)).** The wait ends at the next successful signer call made by something else in the controller, not when the signer returns: `has_answered()` is a passive flag set by any signer call that observes the signer's boot. The wait ended 0.12 s after the key reconcile's own retry (its backoff steps of 16 s, reaching 30 s) settled with the signer. Which other callers could end it sooner was not established, so no upper bound is claimed below the 60 s limit.
- **Held-wrap half: NOT RUN on a host.** A wrap held while the signer is down and then committed exactly once needs a second trusted node identity and a relay the throwaway controller (inside the rootless network namespace) can reach, which on this host would mean a LAN-facing bind. That half is covered by the tests CI runs and by reading `unwrap_holding` and `signer_unavailable` in `federation.rs`.
- The throwaway node was given a federation CA file but no peers, so no relay was dialled.

<a id="alpha24-check4"></a>
### 4. One instance per socket (#93): PASS, with a documentation fault

Run as root under systemd, with transient units, staged alpha.24 binaries and throwaway sockets only; nothing live was touched, and every unit and file was removed afterwards.

- **Egress proxy** (unit user: unprivileged). A second instance started by hand with the same flags exited **75** with `refusing to start: <lock file> is held: the service is already served by another process`; the socket (same inode) and the first instance, still accepting, were untouched. As a unit, the manager reported `Result=exit-code` with `ExecMainStatus=75` (`status=75/TEMPFAIL`). After a SIGKILL of the first (socket and lock left behind), a new instance started over the stale lock file, with a new socket and the same lock file. A clean stop removed the socket and left the lock file, as documented.
- **Sidecar relay** (root, as the shipped unit): the same: exit 75 by hand, `ExecMainStatus=75` as a unit, socket unchanged, a restart over a stale lock worked.
- **Memory service** (no database contact): with the lock file held by another process, exit 75 by hand and `ExecMainStatus=75` as a unit, and no socket made. A control after releasing the lock got past the lock and failed at the database (exit 1, connection refused), so the lock is taken before the database is opened.
- **Fault found: a lock file left by a dead process does not always block nothing.** If root once ran the service in a directory owned by an unprivileged account, the lock file is root-owned at mode 0600. Starting the service afterwards as the unprivileged account **fails with exit 1 and a "Permission denied" on the lock file, not 75**, and stays down until the file is removed or its owner changed. The [host README](../../../deploy/host/README.md#one-instance-per-socket-lock-files-and-exit-status-75) already describes this case; the upgrade guide's sentence "a lock file left behind by a process that died blocks nothing" did not. The guide is corrected in the same change. (In the code, the lock file is opened read-write, which fails for another uid before the owner check that accepts root is reached.) To reproduce: run the egress proxy once as root with its socket in a directory owned by `nobody`, stop it, and start it as `nobody`.
- On the real nodes' host services the lock files also came out root-owned at mode 0600 when root restarted a service (see the [addendum](#alpha24-addendum)).

<a id="alpha24-check5"></a>
### 5. `stratum-host.sh check` item 10, the relay: PASS

`check` was read first (it writes nothing), then run from a root-owned copy of the tag's `deploy/host` against the live arguments.

- With the installed relay at alpha.24: `PASS item 10 federation relay: ... reports 0.1.0-alpha.24, the release's version`.
- With `--release-version 0.1.0-alpha.23`: `FAIL`, naming both versions and the remedy ("rebuild the relay from the release, replace the binary and restart").
- From the release tree **as unpacked by the node's account** (so `RELEASE_VERSION` is not root-owned): `INFO`, with the installed version and the reason, and nothing compared. **A release tree unpacked as the node user gives INFO, not PASS.**
- Pointed at an old relay owned by the node's account: `FAIL ... owned by uid ..., not root`, returned before the binary was run.
- Overall exit 1 in every run, from an unrelated item 5 failure (the staged installer inputs were not passed). The relay unit was untouched (same process, no restart).

<a id="alpha24-check6"></a>
### 6. The gate's reset of a stalled client: PARTLY

A throwaway member's alpha.24 client in pipe mode through the gate's published loopback port, `yes` running in the session, the client stopped (SIGSTOP). Three runs, the same result:

- **The gate's side: PASS, from its log and the code.** The gate's request log recorded `"decision":"session_stream_client_stalled","status":101` with `bytes_out` of about 64.9 MB (the stream is counted), **at most 16.2 s after the stop** (the harness polled every 0.5 s, so these are upper bounds: about 6 s to fill the buffers, then the 10 s bound). At the same instant the controller logged `workspace session stream closed ... reason="client_closed"` (the gate's cut reaches the controller as the client closing; the controller's own 10 s bound never fired) and the runner logged `workspace session relay closed` with `reason="controller_closed"` (once) or `"controller_write_failed"` (twice). **The new end reasons are therefore read on a host.** The gate's own socket to the client was not observed.
- **The client's side: NOT reset.** The client's own TCP connection to the published port **stayed `ESTABLISHED`, receive queue about 1 MB, for the whole hold after the gate's decision: 127 s, 30 s and 134 s** in the three runs, until the client was resumed. In one run `ss` showed the other end of that connection: the **rootless port forwarder, holding about 7 MB unsent** to the client, established for the whole hold. On resuming, the client drained the 37 to 39 MB held in between and exited 2 (`the session stream ended in the middle of a frame` or `was cut: the connection closed without a close frame`).
- **What can and cannot be said.** "The gate resets a client that does not read" is **true at the gate's own socket per its log and code, and was not observed end to end.** On this shipped rootless deployment the client reaches the gate through the port forwarder, which keeps the client's connection and the buffered output until the client reads. **The member-visible hold is not fixed on a rootless deployment**: it is the same picture as alpha.23's 240 s hold, with the gate's side and the logs changed. This is [issue #103](https://github.com/DreamLab-AI/stratum/issues/103).
- **A quiet terminal: PASS.** A member attached and left the terminal quiet for 330 s (only the multiplexer's status refresh crossed, about 500 bytes a minute). The client's connection was established at every 30 s check, the gate and controller logged no stream decision during the idle, and a marker typed afterwards was echoed back through the stream. Closing the client then logged `session_stream_closed` at the gate, `client_closed` at the controller and `controller_closed` at the runner.
- **Not run:** a reset seen at the client on a path with no port forwarder. The client accepts only a loopback `--connect`, and on this host loopback reaches the gate only through the forwarder. An attempt to observe the gate's own socket inside the rootless network namespace entered the host's namespace instead; its first reading ("the gate-side connection gone 0.54 s after the stop") came from a filter that matched nothing even before the stop, and **is withdrawn and not used**.

<a id="alpha24-check7"></a>
### 7. A session ceiling far ahead of the clock: PASS, with a client-side finding

The throwaway controller was stopped, `session-ceiling` set to one year ahead (owner and mode kept) and the controller started.

- At start the controller logged a warning with the file, the gap in seconds and the remedy ("to clear it, stop the controller, delete the file, and start the controller again"). Every attach answered 503 every 30 s, and the text said "the node's session ceiling is ahead of the clock, so session requests are refused until the clock reaches it; the operator can clear it by stopping the controller, deleting its session-ceiling file and starting it" with the long `Retry-After`.
- **Finding (low severity, [issue #105](https://github.com/DreamLab-AI/stratum/issues/105)).** `stratum attach` first printed its own note `the node has only just started; waiting for it, then trying again`, retried for its whole 180 s budget, and only then printed the server's accurate message. The note is printed for any `busy` answer with a `Retry-After`, whatever the body says (`crates/stratum-node-cli/src/gate.rs`). A member waits three minutes under a misleading note. (The client's exit status was not captured.)
- **The remedy worked:** stop, delete the file, start: no ceiling warning, the file rewritten to the start plus about 62 s, the attach waited 61 s (with the note, correctly this time) and then answered `reused`.

<a id="alpha24-a23-checks"></a>
## Checks of `0.1.0-alpha.23` that led to this release

Six checks of the alpha.23 images were run earlier on 13 December 2026 on a throwaway second node on the same host (own Compose projects, own loopback ports, volumes, bridges, slot directory and host-script state, no federation), sharing the node daemon user and the tenant daemon with the real node. The real node's workers, scheduled installations and audit chain were compared before, during and after: no difference. The throwaway node was removed completely. These are the checks that [alpha.23's record](alpha23-host-run.md) lists as not run, and their findings are what alpha.24 changes.

| Check | Result |
|---|---|
| 1. Stalled terminal and blocked-write bounds | PARTLY |
| 2. Worker recreation on drift | PASS |
| 3. Operation ids across a membership generation | PARTLY (PASS for the documented rule) |
| 4. An unwritable `session-ceiling` | PASS |
| 5. A damaged `session-ceiling` at start | PASS, with a finding |
| 6. The enforcement rescan | PASS, as "an undecodable row at the start scan" |

1. **Terminal relay bounds: partly.** The bounds and the revocation hold; why a stream ended was not logged. With the client stopped and the session writing without end (about 8 MB/s), the controller ended the stream 15.7 s after the client stopped reading: about 5 s for the buffers between them (about 40 MB through the gate and the port forwarder) to fill, then the 10 s write bound. Stopping the worker side needs the tmux server stopped: a stopped `tmux attach` client does not stall the pseudo-terminal, because tmux passes the terminal to its server, which keeps reading. With the server stopped, the stream ended 15.5 s later. A suspension during a blocked write made the controller end the stream within 0.5 ms in both directions, and the gate refused the member's next request with 403 at once; with the client stalled, the client's own connection stayed open until it read again and then delivered about 25 MB of output produced before the suspension. Not shown: which end's 10 s bound fired. **Findings:** (a) neither the controller nor the runner logged why a stream ended (`sessions.rs`, `workspaces.rs`); (b) the gate piped a session stream with `copy_bidirectional` and no write or idle deadline (`handler.rs`), so a client that stopped reading kept its connection, and tens of MB of buffered output, after the controller had ended the stream: held for 240 s in the test (its limit). The hold was observed end to end (the client's socket ends at the rootless port forwarder), so the attribution to the gate rested on the code, which [the alpha.24 run above](#alpha24-check6) then qualified. Also seen: the `tmux attach` client of an ended exec stays in the worker and attached to the session until the worker stops (six left after six streams).
2. **Worker recreation on drift: pass.** Changing only `--workspace-tmp-bytes` recreated the worker at the next attach (a new container with the new `/tmp` size; the runner's warning `drifted=["tmpfs"]`), and the next attach reused it. No recreation for: a flag raised from one value above `--max-tmp-bytes` to another; a worker re-created through the daemon API with no difference (control); the same with the `/tmp` options reordered; the same with `size=1g` for `size=1073741824` (the daemon echoed both strings as sent).
3. **Operation ids across a membership generation: partly (pass for the documented rule).** A release finished in generation 1 under id X; after purge and rejoin (generation 2, a slot held again), X answered 409 conflict and released nothing, while the same release under a fresh id succeeded. Once generation 2's slot was free again, X returned generation 1's stored answer, as documented (the 409 applies while the member holds a slot). The 409 text, "operation id was used for a different request", describes an identical request. A grace of 0 days still leaves about 120 s before purge.
4. **Unwritable `session-ceiling`: pass.** A directory in place of the file, and separately the file made immutable: the attach answered 500 with no session, the log said "the session ceiling file could not be written" with the cause, and after restoring, the next attach worked. Not run: a full or read-only state volume.
5. **Damaged `session-ceiling` at start: pass for garbage, a truncated number and an empty file** (warning, fence on start plus 60 s, a captured request replayed at once answered 503 and later 401, the file rewritten). Shown on a host for the first time, as documented: a valid but lower value is trusted, and a request captured just before the stop was accepted after the start. **Finding:** a valid value far in the future was trusted with no warning, so every attach answered 503 with a `Retry-After` of a year and the message "the node has only just started" until the file was deleted. Alpha.24 added the warning and the accurate message; check 7 above ran it.
6. **Enforcement rescan: pass, shown with an undecodable store row at the start scan** (an I/O failure of the store was not run). With one member row the decoder refuses, the start scan failed and was retried at 5, 10, 20 and 60 s and on a wake, while the worker of a member suspended before the restart kept running; a member suspended meanwhile had its work stopped at once by the event path; with the row repaired, the next scheduled retry (up to 60 s later; 9 s in the test) stopped the remaining worker. Control without the bad row: the start scan stopped it 0.14 s after the controller came up. Observation: while the row could not be decoded, the gate's directory could not be refreshed (it reads every member), and a member suspended meanwhile could still write to their pod through the gate (seen for 60 s); by design this is bounded by the gate's 300 s directory lease (read in the code, not observed past 60 s). That is [issue #99](https://github.com/DreamLab-AI/stratum/issues/99).

Not run in those checks: the I/O-failure path of the enforcement rescan, a full or read-only state volume, which end's 10 s bound fired in the stall cases, and check 1 on the real node.

<a id="alpha24-addendum"></a>
## Addendum: the other three nodes, later on 13 December 2026

The other three nodes were upgraded in place on their existing volumes, runner first. **All four nodes now run `0.1.0-alpha.24`.**

- **No change to the data.** Each node's audit log had the same row count and the same tail hash before and after, with no continuity break.
- **Ready at the new version.** Each answered ready at `0.1.0-alpha.24`.
- **Read with an alpha.24 client.** The alpha.24 client read `status`, the audit checkpoint and the peer list on all four nodes, and three peers were trusted in both directions on each.
- **A signed member read** of the member's own pod worked on two nodes.
- **Host services on one host.** The telemetry service, the sidecar relay, the egress proxy, the memory service and the hub were restarted on alpha.24 binaries, the old process stopped first. Each came back with no restart count. **The lock files appeared root-owned at mode 0600, including one in a directory owned by an unprivileged account** (the case of [check 4](#alpha24-check4): root created it, and the same service started later as the unprivileged account would fail until the file's owner is changed). The egress proxy still answered 403 for a host off its list.
- **A second host.** The federation relay was moved to the shipped unit under its own account, and its four peers reconnected within two seconds. **Not shown: a federated message end to end after the move.**

<a id="alpha24-findings"></a>
## Findings

- **The gate's reset does not reach a client behind the rootless port forwarder** ([issue #103](https://github.com/DreamLab-AI/stratum/issues/103)). The gate's part is in `0.1.0-alpha.24`; whether to change the forwarder's setting, use another port driver or document it as a limit is undecided.
- **The federation start wait ends at the next signer call by something else, not when the signer returns** ([issue #104](https://github.com/DreamLab-AI/stratum/issues/104)). Low severity.
- **`stratum attach` shows its generic "only just started" note for its whole 180 s budget against a node whose ceiling is ahead of the clock** ([issue #105](https://github.com/DreamLab-AI/stratum/issues/105)). Low severity.
- **A root-owned lock file blocks a later start as an unprivileged account** with exit 1, not 75 (check 4 and the addendum). Documented in the host README; the upgrade guide now says so.
- **The tag's archive has a top-level directory**, which a build script written for alpha.23's archive does not expect (see [the upgrade](#alpha24-upgrade)).
- **A release tree unpacked as the node's account gives `check` item 10 an INFO**, not a PASS (check 5).

<a id="alpha24-did-not-verify"></a>
## What this run did not verify

- **PM31 with a real member's worker on the real node.** `reused` was read on a throwaway member only.
- **Issue #90's held-wrap half:** a wrap held while the signer is down and committed once, on a host. Tests in CI cover it.
- **A reset of a stalled client seen at the client on a path with no port forwarder**, and the gate's own socket during the hold.
- **A federated message end to end after the relay move**, on either host.
- **The sidecar relay and the memory service as host services on the multi-user node:** neither runs there as a host service (they were run as transient units in check 4).
- **The enforcement rescan against a failing store, a full or read-only state volume, and a rootful host.**
