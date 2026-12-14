# `0.1.0-alpha.26` host run: the upgrade of four nodes and the first `stratum vault` run (14 December 2026)

One run on 14 December 2026, UTC, by one person, after the `0.1.0-alpha.26` tag. **All four nodes were upgraded in place from `0.1.0-alpha.25` and read with the alpha.26 client. `stratum vault` was then run once against one live node, as a test member.** This file is the record behind the host-status lines for the alpha.26 changes in the [README](../../../README.md#maturity) and the [upgrade guide](../../../deploy/README.md#what-has-not-been-run-on-a-host-alpha26).

As in the [alpha.25 record](alpha25-host-run.md), the values below are counts, modes, durations, status codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, domain names, member names and keys, container and operation identifiers, backup names and every hash. No secret was printed.

**How to read the results.** Each check says what was seen. Where a result rests on a log line or on the code and was not seen on a host, the text says so. **Nothing in this run was a throwaway instance: the four nodes are real, and the vault run wrote to a real node's pod (as a test member, cleaned up afterwards).**

<a id="alpha26-upgrade"></a>
## The upgrade of four nodes from `0.1.0-alpha.25`

**Each node was upgraded in place and nothing was rolled back or repaired.** The four are a forum-tier node and a second node on one host, a two-member node on a second host, and the multi-user node (two container daemons, rootless) on a third. The order was the forum-tier node, the second node on its host, the two-member node, then the multi-user node.

- **Node images only.** The images were built on each host from a `git archive` of the tag (checksum compared before use), every target with exit 0, and the runner image loaded into the tenant daemon where there is one. **No host service was rebuilt or restarted**: the relay, the egress proxy, the hub and the telemetry service stayed as they were. The host facts read before and after on the multi-user node (service state, start times, restart counts, binary checksums, the relay's unit text, established peers) were the same, and the host-side `readyz` answered `0.1.0-alpha.25` before and `0.1.0-alpha.26` after.
- **The relay was deliberately left at its old version.** The [upgrade guide](../../../deploy/README.md#upgrading-from-010-alpha25) says to rebuild and reinstall `stratum-relay` on a federating node, because `stratum-host.sh check` fails on any difference from `RELEASE_VERSION`. That was not done here, so **on every node here that federates, `stratum-host.sh check` would report the relay as differing. It was not run.** No source of the relay changed between the tags.
- **The installed `stratum-instance` wrapper was kept.** On the forum-tier host it was compared with the stored copies from alpha.22 to alpha.25 and was byte-identical to each (the alpha.26 copy is unchanged from alpha.25), so it was left as installed.
- **Order, on every node.** The runner (tenant project) was recreated first (0.3 to 1.0 s). Then the node and signer containers were stopped, and on the multi-user node the egress-jobs container too: the node in 0.3 to 0.7 s, the signer in 0.1 s, egress-jobs in 0.1 s. The state and keys volumes were copied aside (a backup directory on the host; sizes 488 KiB to 187 MiB). Then the node project was recreated with `compose up -d` in 1.6 to 3.5 s, and `/readyz` answered 200 with version `0.1.0-alpha.26` on all four. The Compose files and overlays came from the running containers' labels, so each node came back with the overlays it had (the multi-user node's node project used 4 Compose files including one egress overlay).
- **Before and after, read with the alpha.26 client on each node.** The client's reading was the same before and after on every line except the version:

| Node | Schema | Audit rows | Tail sequence and hash | Members (active, removed) | Installations | `backup list` | Peers trusted both ways |
|---|---|---|---|---|---|---|---|
| Forum-tier | 10 before and after | 75 | same | 1, 2 | 0 | 0 backups | 3 |
| Second node, same host | 10 before and after | 1,059 | same | 0, 12 | 17 | 1, verifying | 3 |
| Two-member node | 10 before and after | 1,635 | same | 2, 4 | 11 | 1, verifying | 3 |
| Multi-user node | 10 before and after | 23,230 | same | 3, 8 | 13 | 5, all verifying | 3 |

  `status` read ready and the restore hold line was absent (not held) on each. The `public_config_hash` and the digest of `config show` were the same before and after on each node. The audit chain showed 0 continuity breaks in the node's own store on each, before and after. The workspace slot table (slot, state, owner prefix, generation) was the same before and after on every node.
- **Armed calendar installations (multi-user node).** There were 2 armed rows. They were compared field by field before and after the upgrade: no differences. The comparison's two negative controls, an altered time zone on one row and a dropped row, were each detected.
- **Long-running workspaces kept their identity.** On the multi-user node the two long-running member workspaces kept their container identifiers and start times across the runner recreation and the node recreation. On the two-member node the one running workspace kept its identifier and start time (a second workspace there was already stopped, from 12 December, and stayed so).
- **Signed member reads with the alpha.26 client.** A read of the member's own pod root succeeded (exit 0) on the two-member node and the multi-user node, where the operator holds a member key. The second node on the forum host has no active member (all 12 removed): a read as a former member was refused with 403 `forbidden: requester is not an active member`, as expected. On the forum-tier node the one active member's key is not held by the operator, so only its **public gateway** was checked, which answered HTTP 200; no signed read was made there. The second node's public gateway also answered HTTP 200.
- **`stratum backup list`** (new in alpha.25) answered with exit 0 on all four nodes both before and after, with the same lists.
- **Federation after the restart.** On the multi-user node the controller's log showed the federation relay subscription connected within 1 s of the node starting. No node log line about an unreachable signer was looked for or seen on the other three.

**Not shown by the upgrade:** the host services at alpha.26 (they were not rebuilt), `stratum-host.sh check`, a rollback, and any change in what a node does, since alpha.26 changes no node behaviour (the only node source change is a link-count conversion that is an identity on x86-64).

<a id="alpha26-vault"></a>
## `stratum vault` on a live node (first host run of slice 5b)

One run against one of the four nodes, signed as a test member with that member's own key file, with **two folders standing for two computers** (call them A and B) and a vault name of its own. The commands ran in the order below; the exit code is from the client.

| Step | What was done | Result |
|---|---|---|
| 1 | `vault status` before any push | "a push would send to the pod: 3"; the pod holds no vault yet; exit 0 |
| 2 | First `push` from A: 3 notes (one in a subfolder, one with a space in its name and a non-ASCII byte in its content) | sent 3; revision 1; exit 0 |
| 3 | `pull` into an empty B | wrote 3; revision 1; exit 0. Folder contents compared by SHA-256: equal (see limits) |
| 4 | `push` again with no change | "up to date (revision 1)", nothing sent; exit 0 |
| 5 | Both A and B edited the same note. B synced first, then A | B: sent 1, 1 superseded blob deleted, revision 2, exit 0. A: sent 1, **exit 69**, "CONFLICT": the pod's copy kept the name and A's version was saved as `<name>.conflict-<8 hex>.md`; revision 3 |
| 6 | B synced | wrote 1 (the conflict copy), revision 3, exit 0. Folders compared: equal |
| 7 | In A: rename a note in the subfolder and delete the note with a space in its name, then sync A then B | A: sent 1, "removed from the vault: 2", **"renamed (no data moved)"**, 1 superseded blob deleted, revision 4. B: wrote 1, **deleted 2** from the folder (the old name and the deleted note), exit 0. Folders compared: equal |
| 8 | A appended to a note and pushed (revision 5). B added a new note and tried to push while behind | B refused with **exit 31**, `precondition_failed: the pod holds a newer revision than this folder last synced: run vault pull first`. B then synced (wrote 1, sent 1, revision 6) and A synced (wrote 1). Folders compared: equal |
| 9 | A listing of the member's pod root | a `vault/` container beside the existing `.acl` and `profile/` entries, and no note names (the notes are held as content-named blobs) |
| 10 | Clean-up: empty A, push; B pulls | "removed from the vault: 4", 4 superseded blobs deleted, revision 7, exit 0; B deleted 4 from its folder and was left with 0 files. A final `status`: up to date, revision 7 |

- **The node's audit tail did not move.** The node's audit checkpoint read the same sequence after the run as before it (`vault` writes through the pod routes and no audit row is written for it).
- **Folder equality** was checked by SHA-256 of the files after steps 3, 6, 7 and 8, and was equal each time. Exit codes 0, 69 and 31 were seen where the guide says to expect them.

**Limits of this run, stated plainly.**

- **3 to 5 small notes only**, not a vault of thousands; the request pacing of 8 a second was not stressed and no 429 was seen.
- **Both "computers" were folders on one host using one key file.** That is not two machines, two clients or two clocks.
- **The comparison helper did not hash the one file whose name contains a space (it was deleted in step 7, so it was in the comparisons after steps 3 and 6)** (a fault in the test script's `xargs`, which reported "No such file" for the two halves of the name, on every comparison). **Equality for that file rests on the push and pull counts, not on a hash.** The other files were hashed.
- **Not exercised:** exit 70 (another vault command holds the lock), `vault repair`, `--include-obsidian-config`, the size limits (a file over `limits.max_pod_body_bytes`, a manifest over 8 MiB), and the 8 requests a second pacing.
- **Left behind.** An empty vault (a manifest at revision 7, no notes) remains in that test member's pod.

<a id="alpha26-not-run"></a>
## Not run on a host

- **`stratum-deploy`**, at all.
- **The pods-only profile.**
- **Any arm64 node.** All four nodes are x86-64.
- **The fixed `deploy/stratum-memory-backup.sh`** against a real member's database. This run did not touch a memory database.
- **`deploy/gcpu/`.** Nothing in this run read or deployed it.
- **The in-place restore of a live node** (FR24 of the [Step 5 contract](../../expectations/step-5.md)).
- **`stratum-host.sh check`** at alpha.26, and the host services at alpha.26 (relay, egress proxy, hub, telemetry were left as they were).
- **`stratum vault`** at scale, on two machines, and the cases listed under the limits above.
- A federated read or message, and the subscription rule with egress off, were not exercised.

<a id="alpha26-caveats"></a>
## Caveats

- One person ran and read everything; the figures come from captured command output, not from a second observer.
- The comparison of audit, member and installation counts is by the operator's own queries of each node's store and by the alpha.26 client. A change in a table the queries do not read would not be seen.
- The vault run is one run. It shows the commands working against a real gate and pod once, in the order given; it is not a soak.
