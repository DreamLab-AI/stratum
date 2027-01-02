# A departed member's host services: retire after the purge

[Decision register](ADR.md) · [Host services for a member (D25)](host-reconciler.md) · [Host preparation](../../deploy/host/README.md)

## D26 · `member-retire` removes a purged member's host services, so a returning key starts empty

**Draft for the operator, 18 December 2026, revised the same day after a review against the code. Not agreed, not built.** Extends D08 (operations) and D25 (host services for a member); constrained by D10 (a key is the principal), D12 (operator trust), D16 (one memory writer) and D17 (the host's own root-written lists). Applies to the full profile only.

**Owner decision, 2 January 2027:** accepted. The final memory dump is kept for 90 days from the day it is taken, then deleted. Not built: no command takes the dump or deletes it yet.

### The problem

Removal and purge are controller actions. Neither reaches the host.

| Action | What it does today | What it leaves |
|---|---|---|
| `stratum member remove` | Marks the member `removed` and sets the purge date. Revokes their unredeemed invitations, their leases (cancelling the jobs) and the grants they made. Marks their installations removed and their application keys for destruction | All pod data, and everything on the host |
| `stratumd purge --member`, with the controller stopped | For a `removed` or `cancelled` key: deletes `pods/<hex>/` and its suffixed siblings, records `purge.begun` and `purge.done`, marks the workspace slot for wiping | The member row, and everything on the host |
| Readmission (administrator only) | Reuses the same row and DID under the next generation, after checking that pod data is absent and no workspace names the key. A cancelled key that never had pod data returns without a purge | Nothing on the host is checked |

What the host keeps for one member is keyed by the public key alone. No per-member host file or service carries the generation (rows in the optional team memory do).

| Host state | Removed today by |
|---|---|
| Memory database and role `stratum_t_<first 16 hex>` | nothing: the repository holds no `DROP` statement |
| Password file `<secrets dir>/<hex>.pgpass` | nothing |
| The member's memory server | nothing: it keeps running after removal |
| Memory directory, grant directory, bindings directories | nothing: `undo` deliberately skips them |
| Gateway member table and socket directory | a hand edit and a gateway restart |
| Consent file entries | a hand edit |
| The member's table in `members.toml` (D25) | a hand edit |
| Project mounts naming the member (`project-mounts.toml`, D17) | a hand edit |
| Gateway usage counters (member, day, route, model, token counts and cost; no content) | age: rows older than 400 days are deleted when the gateway starts |
| Memory backups: the backup script dumps every database matching the name pattern | the operator's retention |

Two consequences follow.

1. **A purge does not finish the deletion.** The member's memory database, the largest store of their own words outside the pod, survives a purge and is dumped by every later memory backup. No purge removes the member's directories either. (When this was written the host script and its README said they "go with their purge"; both were corrected on 21 December 2026, and the script's closing message on 2 January 2027.)
2. **A returning key meets its old state.** A readmitted member holds the same key, so the same database, password file, directories, model routes, budgets, consent and project mounts. Their memory server was never stopped, so it serves the old database to the new membership without any host command being run.

### Decision

1. **One host command, `member-retire --member <hex>`, with `--plan`.** It is the reverse of `member-apply` (D25) and has the same form: the operator names the member, the command holds no key, and `--plan` exits 0 with nothing to do or 3 with changes pending. It stays separate from the purge, because the purge needs the controller stopped and retirement needs the running node's answer. The order is: remove, stop, purge, start, retire. The purge's output and its guide end by naming `member-retire`.
2. **The operator also gives the node's view of the member.** Every member route needs the administrator key, which the command does not hold. The operator captures the view with `stratum --json member show` and passes the file. The view must name the same key, in state `removed` or `cancelled`, with the purge finished and no workspace. This catches a slip: the wrong key, or a live member. It is a check on the operator's input and no second authority. For it, the member view gains `purged_at`, which the controller already stores. A cancelled key is purged first like any other, so one condition covers both states.
3. **Refusals.** The command refuses:
   - while the node reports a restore hold, as `member-apply` does. A restored node reports its membership as the backup held it, so a member readmitted since then would look purged, and retirement would drop their current database;
   - when another key the node lists shares the database name's first 16 hex characters. Provisioning would have given that key the same database.
4. **A final dump by default.** The command takes one last encrypted dump of the member's database with the existing backup script before dropping it. The dump is kept for 90 days and then deleted (owner decision, 2 January 2027). `--no-final-dump` skips it and the output records the skip. Removal of a pod requires an administrator archive unless a waiver is signed, and this is the same rule for memory.
5. **What it removes, in this order:**
   - the member's memory server: stopped, and its generated definition removed;
   - the database and role, only where the database is named `stratum_t_<first 16 hex of this key>`, is owned by the role of that name, and this host holds the key's password file. It is dropped without force, after the memory server has stopped and no session is connected. It shares a lock with the backup script, so a dump in progress is never broken and never breaks the drop. A refusal is reported and the next run retries. A role that still owns something is reported and left;
   - the password file;
   - the memory directory, the grant directory and the bindings directories;
   - the member's lines in the block `member-apply` owns in `gateway.toml`, validated as a whole file before the rename. The gateway restart follows D25's rule: reported as required, and done only with `--restart-gateway`. The member's socket directory goes after the restart.
6. **What it moves out of use.** The member's table in `members.toml` and their consent entries are moved, unchanged, into a root-owned dated file. They stay as the operator's record and nothing reads them as live. A returning member therefore gets no model route and gives consent again.
7. **What it reports and leaves:**
   - project mounts naming the key. D17 makes that file the host's own list, so the command does not edit it. It lists the entries, and `check` goes on listing them until they are gone;
   - gateway usage counters. They are the operator's record of spending and hold no content. A returning key continues under the same daily and monthly budgets, and its current month includes the earlier membership's usage.
8. **One record, deleted last.** `member-apply` records, per member, when it first made their services. `member-retire` deletes that record as its final step, so a record still present means the retirement is unfinished and the next run resumes it.
9. **The check that catches a skipped retirement.** The comparison in D25 reads member views the operator captured, and gains two findings:
   - a member the node reports as `removed` or `cancelled` whose host services are still present;
   - a member whose current admission is later than the host's record of first making their services. That member is using state from an earlier membership. Readmission resets the admission time, so the comparison needs no new field. It can fire falsely when `member-apply` is run between an invitation and its redemption, and the output says so.
   Both are lines of output. Nothing here stops a readmission, because the controller cannot see the host. This check is the only signal that a retirement was skipped.
10. **The restore guide changes.** It says today to restore every memory dump that was kept, which brings a retired member's database back. It will say: restore a dump only for a member the restored node reports as provisioned, active or suspended; then purge and retire again each member it reports as removed.
11. **The backup script tolerates a database that disappears** between its listing and its dump. Today the first failed database ends the run and every later member's dump is skipped.
12. **The words are corrected.** The host script, its README and D25 stop saying a member's directories go "with their purge". They go with `member-retire`. *Done in part, 21 December 2026:* the script and its README now say that no purge removes them (the script's closing message since 2 January 2027); they will name `member-retire` once it exists.

### Not in this decision

- **Deleting the member row.** The controller keeps it so that a returning key gets the next generation.
- **Grants made to a departed key.** A memory grant names a key on another trusted node, which asks through that node. Membership here never made such a grant work, and removal is documented to leave other members' grants to the key untouched. Ending them on departure would amend the grant contract and needs its own case.
- **Enforcement work for departed members (issue #76).** Each controller start queues a stop and a list for every removed member. A finished purge does not prove that a stop ever succeeded, so purge state cannot be the reason to skip them. The fix is a durable record of a proven stop, as a controller change of its own.
- **Removing a member's database from existing backups.** Backups are whole and encrypted. Retention is the operator's.
- **Blocking readmission from the controller.** It would need the controller to see the host, which D12 and D25 refuse, or an administrator's unverifiable statement.
- **The 16-character database name.** Provisioning a second key with the same first 16 hex characters would hand it the first key's database. The chance is negligible. `member-apply` reports a database it did not make, and `member-retire` refuses when another key shares the prefix. The name is not changed here.
- **A memory database on the host's own PostgreSQL.** Provisioning supports a PostgreSQL container only. Retirement supports the same, until D25's second shape is built.

### Not yet checked

- Whether the slot wipe clears the per-slot login and cache directories on the host. If it does not, they are a member's state that survives under a slot's name.
- Whether purging a cancelled key with no pod data completes and records `purge.done`.
- Whether the gateway removes the socket directory of a member it no longer lists.

### Tests

With stubbed commands, as `deploy/host/tests` does: a live member is refused; a removed member whose purge has not finished is refused; a view naming a different key is refused; a restore hold refuses; a shared name prefix refuses; a purged member plans the expected removals and a second run plans none; the final dump is taken, and its skip is recorded; a database not owned by the member's role is reported, not dropped; a connected session defers the drop; the gateway file is validated whole before it is replaced; the member's table and consent entries end in the dated file and nowhere live; a failure part-way leaves the record, and the next run completes; a returning key after retirement gets new services and no route; a returning key without retirement is reported by the check. For the backup script: a database that disappears mid-run is skipped and the rest are dumped.

### Cost

One more command the operator must run after a purge, one more field in the member view, and a deletion that cannot be undone except from the final dump. Against that: today the deletion is not complete, and nothing says so.

### Open questions for the operator

1. Is a final dump by default right, or should retirement take no copy unless asked? A dump keeps the member's memory for as long as you keep the file. *Answered by the owner decision of 2 January 2027: the dump is kept for 90 days.*
2. Should a departed member's usage counters stay until they age out, as drafted, so that a returning key continues under the same budgets?
3. Should the comparison record the generation instead of the time? It is exact and has no false positive, but `member-apply` would then need the member's view as well as their key.
