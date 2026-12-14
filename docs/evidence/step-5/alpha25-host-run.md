# `0.1.0-alpha.25` host run: the upgrade of four nodes and the restore drill (14 December 2026)

One run on 14 December 2026, UTC, by one person, after the `0.1.0-alpha.25` tag. **All four nodes were upgraded in place from `0.1.0-alpha.24` and read with the alpha.25 client. The alpha.25 restore, backup and memory-backup changes were then run on a throwaway pair of nodes with no route out** (the [drill](#alpha25-drill) below). This file is the record behind the host-status lines for the alpha.25 changes in the [README](../../../README.md#maturity), the [roadmap](../../design/roadmap.md), the [Step 5 contract](../../expectations/step-5.md) and the [upgrade guide](../../../deploy/README.md#what-has-not-been-run-on-a-host-alpha25).

As in the [alpha.24 record](../step-4f/alpha24-host-run.md), the values below are counts, modes, durations, status codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, member names and keys, container and operation identifiers, backup names and every hash. No secret was printed.

**How to read the results.** Each check says SHOWN, PARTLY or NOT RUN. Where a result rests on a log line or on the code and was not seen on a host, the text says so. **Every check of the drill ran on throwaway instances unless the text says it ran on a real node.** The real nodes were only upgraded and read.

<a id="alpha25-upgrade"></a>
## The upgrade of four nodes from `0.1.0-alpha.24`

**Each node was upgraded in place and nothing was rolled back or repaired.** The four are a forum-tier node and a second node on one host, a two-member node on a second host, and the multi-user node (two container daemons, rootless) on a third.

- **Images only.** The node images were built on each host from the tag's source archive (checksum compared), every target with exit 0, and the runner image loaded into the tenant daemon where there is one. **No host service was replaced**: no source of the egress proxy, the sidecar relay, the memory service, the federation relay, the hub or the telemetry service changed between the tags, so they stay at the version they had.
- **Order, on every node.** The runner first (recreated in 0.3 to 0.8 s), then the node project: the node and signer containers (and the egress-jobs container where there is one) stopped in 0.1 to 0.6 s each, the state and keys volumes copied aside, `compose up -d` in 1.7 to 2.8 s, and `/readyz` answered 200 with version `0.1.0-alpha.25`. The Compose files and overlays were taken from the labels of the running containers, so each node came back with the overlays it had. The schema stayed at 10.
- **Before and after, read with the alpha.25 client on each node.** `status` ready; the restore hold not set; three peers trusted in both directions; the configuration hash and the public configuration hash the same; **the audit checkpoint the same sequence number and hash** (the four chains hold 75, 1,059, 1,635 and 23,230 rows). A signed member read of the member's own pod root answered on the two nodes where the operator holds a member key.
- **`stratum backup list` is the first alpha.25 route read on a real node.** Before the upgrade each node answered `not_found: no such route` (client exit 13), as an alpha.24 node does. After it, each answered with exit 0: 0, 1, 1 and 5 backups, every one verifying.
- **`federation.egress_enabled` was already true on all four**, so the alpha.25 rule that a node with egress off holds no relay subscription changed nothing here. That rule was not shown on a real node.
- **One node logged `signer unreachable at start; serving degraded until it answers` once**, 10 ms before its signer's recorded start, and then came ready. That is the start order of [issue #90](https://github.com/DreamLab-AI/stratum/issues/90); nothing was done about it.
- **On the multi-user node** the two long-lived workers kept their container identifiers and start times, and the two armed scheduled installations were unchanged at every comparison (the comparison's two controls, an altered row and a dropped row, were detected each time). On the two-member node the operator's long-lived worker kept its identifier and start time.

**Not shown by the upgrade:** the restore hold and its release, `backup delete`, the memory-backup script and the subscription rule with egress off. Those are the [drill](#alpha25-drill).

<a id="alpha25-drill"></a>
## The restore drill

<a id="alpha25-setup"></a>
### What was run, and on what

A **scratch pair of nodes**, a **scratch relay** and, on the first node, a **tenant side with two workspace slots**, all with every product network internal, no published port and no route out. The shipped Compose file publishes loopback ports on two networks that are not internal, so an overlay made all six product networks internal and removed the published ports (the resolved configuration had 0 published ports and no host networking). The first node was restored into fresh volumes and a separate project, with the original stopped first. The new `backup list` and `backup delete` were run on the scratch nodes. The memory dump and restore scripts were run against a throwaway Postgres 17.

**The relay binary was a copy of the host's installed one, which reports alpha.24, not alpha.25.** Its version was read once by running the installed binary with `--version`; after that only the copy ran, in a scratch container. Relay observations are by address, not key: a gift wrap's outer key is fresh each time and the relay logs no keys, so "not seen by the relay from the node's key" is shown as "not seen from the node's address". No real peer, relay or internet was involved, and the four real nodes were not touched by the drill.

<a id="alpha25-results"></a>
### Results against the contract rows

Rows are those of the [Step 5 contract](../../expectations/step-5.md). FR1 to FR6 are tests only and are not in the table.

| Row | Result | One line of evidence |
|---|---|---|
| FR7 | SHOWN | `verify-restore` with another node's identifier: exit 1 naming both; with the right one: exit 0, every key challenged, installations printed. |
| FR8 | SHOWN | A suspension made after the backup and re-applied before the gate started read `enforced` once the gate and proxy ran. |
| FR9 | SHOWN | A pod file read through the restored gate had the same SHA-256 as before; an unsigned read gave 401. |
| FR10 | SHOWN | A live installation's required secret read `missing` with 1 `secret.lost` record; after the member set it, the next scheduled occurrence ran 1 job that read it (status 200, 36 bytes). |
| FR11 | PARTLY | No job ran between the restore and the owner's signed `resume` (count 2 before, an occurrence passed); after it, the next occurrence ran exactly 1 job (count 3). The missed-run policy is `run-latest` and the earlier occurrences were not made up; whether that is intended is [issue #118](https://github.com/DreamLab-AI/stratum/issues/118). Operator-cannot-resume: NOT RUN. |
| FR12 | PARTLY | A slot with a matching marker was kept for its owner; a slot whose marker was altered was quarantined (reason `marker_unreadable`). "Never mounted until wiped" and "marker names someone else" were not observed. |
| FR13 | **FAIL as released**, then SHOWN with the fix (below) | The script as released in alpha.25 fails: `restore` exits 1 on every fresh volume ([issue #115](https://github.com/DreamLab-AI/stratum/issues/115)). The rerun with the fix of [PR #116](https://github.com/DreamLab-AI/stratum/pull/116) passed. Federated read under a restored grant: NOT RUN. |
| FR14 | NOT RUN | Review row. |
| FR15 | SHOWN | `stratumd audit verify` on the restored store: exit 0, also with the backup's checkpoint; a wrong hash at the same sequence: exit 1, "diverges from the checkpoint". |
| FR16 | SHOWN | 303 active probes from 11 namespaces before any peer, then 214 from 8 more after the restore: 0 open beyond loopback (unreachable or refused); no default route; a positive control reached the relay by name and address. |
| FR17 | SHOWN | The original showed 0 running containers; the relay's established connections from its address went from 1 to 0 before the restored node started. |
| FR18 | SHOWN | Held: 0 relay handshakes in 45 s, 0 federation audit records added, `status` printed the hold; a configuration apply and a controller restart did not end it. `release-hold`: 1 audit record, first relay connection 0.4 s later, a resend returned the stored answer (still 1 record), a second release: exit 14 (`conflict`). |
| FR19 | PARTLY | One message each way accepted after the release, sender identity unchanged. A replayed wrap refused: NOT SHOWN (no wrap was captured and replayed; the inbox not growing does not tell refusal from non-delivery, and a refused replay leaves no log or audit trace, [issue #118](https://github.com/DreamLab-AI/stratum/issues/118)). Memory-grant read: NOT RUN. |
| FR20 | SHOWN | The scheduled job ran again on the restored tenant side after the resume (FR10, FR11). |
| FR21 | PARTLY | Four planted values had 0 hits in 20 container logs, 5,801 journal lines and 45 evidence files, with a positive control found; key-shaped patterns (`nsec1`, `AGE-SECRET-KEY`, `PRIVATE KEY`) had 0 hits. A fifth planted throwaway test value was not in the search list and reached two of the run's own evidence files through the search query itself; it was removed afterwards. |
| FR22 | SHOWN | After clean-up: 0 containers, volumes and networks in both daemons, 0 mounts, 0 loop devices, 0 unit files, 0 scratch listeners. |
| FR23 | SHOWN | This table. |
| FR24 | NOT RUN | The in-place restore of a live node is operator-scheduled and was not run. |
| FR25 | PARTLY | `backup list`: finished backups only, newest first, with format, checkpoint, size and `verifies`; a staging directory, 2 deletion directories, 2 links and a file were not listed. Altered manifest: NOT RUN. |
| FR26 | PARTLY | One delete wrote exactly 1 `backup.deleted` record; a resend with the same operation identifier returned the same answer and wrote none. Refusals for non-administrators and operation-id reuse: NOT RUN. |
| FR27 | PARTLY | A new operation for the deleted name and an unknown well-formed name: exit 13 (404), no record. Concurrent deletes: NOT RUN. |
| FR28 | PARTLY | 8 malformed names: exit 10 (400), no record. Empty, NUL, absolute and over-long names: NOT RUN. |
| FR29 | PARTLY | A symlink, a dangling symlink and a plain file as backup names: exit 14 (409); the link target was untouched. A link inside a backup: NOT RUN. |
| FR30 | NOT RUN | Tests only. |
| FR31 | PARTLY | Planted (not a real crash): at start a recorded `.deleting-` copy was removed and an unrecorded one was put back and listed; a stale staging directory was also removed, which the guide does not say ([issue #118](https://github.com/DreamLab-AI/stratum/issues/118)). |
| FR32 | NOT RUN | The restored node's list and delete were run after the release; they were not run while the hold was set. |
| FR33 | PARTLY | List line, `delete -y` printing the audit record, and a bare `backup` still making a backup were seen; the prompt and the `DOES NOT VERIFY` wording were not. |

<a id="alpha25-memory"></a>
### The memory scripts

**Provisioning (Postgres 17).** The local socket trusts the admin role (`local ... trust`, then `scram-sha-256` for network clients). Under `log_statement=all` and a zero duration threshold, provisioning left 0 hits for planted passwords in the server log and in its own output, including after a statement forced to fail (exit 3, "password is too short", no statement text logged). A naive statement under the same settings was found, as the control. **Only the server log and the script's own output were shown clean.** The statistics views were not usefully checked (they were read only after the sessions had closed, and whether `pg_stat_statements` was loaded was not checked).

**Dump and restore as released in alpha.25: FAIL.** `dump` made 2 encrypted dumps with no plaintext and an `hnsw` index included, but `restore` exits 1 ("could not read") on every fresh volume, for every member ([issue #115](https://github.com/DreamLab-AI/stratum/issues/115)). Done by hand, the script's own pipeline restored all rows, the extension and both indexes with the same similarity result.

**Rerun with the fix of [PR #116](https://github.com/DreamLab-AI/stratum/pull/116).** A fresh throwaway Postgres 17 with its own volume on an internal network, the fixed backup script and the unchanged provisioning script, 3 members (2 with a table of 5 and 3 rows and an `hnsw` index, 1 provisioned with no table), then the volume destroyed and recreated. Everything was removed afterwards.

- `dump` with one database holding no table: exit 0, `rows_after_dump=unavailable` for it, `3` and `5` for the others, no error line.
- `count` for a member with no table: exit 0, `rows=unavailable`.
- `restore` of both members onto the fresh volume: exit 0 each, `rows=5` and `rows=3`; `count` gave 5 and 3; the `ruvector` extension (0.3.0) and both indexes (primary key and `hnsw`) were back, with the same top-3 similarity result as before the dump.
- `restore` again onto the populated database: exit 1, "already has a memory_entries table (5 rows); restore only onto a fresh memory volume".
- `count` for a database that does not exist: exit 1, "could not read" after the server's own error.

**The fix is not in the alpha.25 tag.** Until a release carries it, restore by hand: provision the member, decrypt the dump once to nowhere (so a truncated file or a wrong identity is refused first), then pipe the decrypted dump to `pg_restore --single-transaction`. A federated read under a restored grant was not run.

<a id="alpha25-defects"></a>
### Defects found

- **[Issue #115](https://github.com/DreamLab-AI/stratum/issues/115): memory restore fails on a fresh volume.** `restore` exits 1 for every member. Fixed in [PR #116](https://github.com/DreamLab-AI/stratum/pull/116), not in the alpha.25 tag.
- **[Issue #117](https://github.com/DreamLab-AI/stratum/issues/117): a restored node's signer has no backup recipients.** The first backup on the restored node was refused with exit 19, "no backup recipient is configured", although the node's configuration still lists recipients. Setting them again works. The guide's list of what a restore leaves out now names it.
- **[Issue #118](https://github.com/DreamLab-AI/stratum/issues/118): three observations.** Whether the first is a defect or the intended rule is not settled. A resumed schedule does not make up missed runs under `run-latest`; a refused replay leaves no log or audit trace; and `start` removes a stale staging directory, which is undocumented.

<a id="alpha25-not-run"></a>
### Not run

- **The in-place restore of a live node** (FR24).
- **The replay clause of FR19**: a replayed wrap refused.
- **The federated memory read** under a restored grant (FR13, FR19).
- **The subscription rule with egress off** on a real node (every real node has egress on).
- Operator-cannot-resume (FR11), a slot "never mounted until wiped" and a slot whose marker names someone else (FR12), an altered manifest (FR25), the refusals of FR26 to FR29 listed in the table, FR30, and the prompt and wording of FR33.

<a id="alpha25-caveats"></a>
### Caveats

- The relay was an alpha.24 binary.
- Relay observations are by address, not key.
- The drill ran on a scratch pair with no real peer, relay or internet. Nothing here shows a restore of a live node in place.
- The memory results come from throwaway Postgres instances, not from a real member's database.
