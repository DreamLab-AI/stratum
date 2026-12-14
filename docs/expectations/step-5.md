# Step 5 expectations: full-stack restore, then knowledge

Source decisions: D08 and R10 (restore), D04, D10, D11 and D16 in [ADR](../design/ADR.md); [knowledge and history](../design/knowledge-and-history.md). Earlier restore rows: [Step 3b](step-3b.md), [Step 4f](step-4f.md). Host record so far: [alpha.19 restore runs](../evidence/step-5/alpha19-restore-host-run.md), [alpha.25 upgrade and restore drill](../evidence/step-5/alpha25-host-run.md). Operator guide: [Restore](../../deploy/README.md#restore). Crates: [`stratum-controller`](../crates/stratum-controller.md), [`stratum-node-cli`](../crates/stratum-node-cli.md).

## Status of this contract

Revision 1 (13 December 2026): slice 5a is written in full, and its hold rows (FR1 to FR6) are built and checked by tests in the release after `0.1.0-alpha.24`. The backup list and delete rows (FR25 to FR33, decision Q6) are built and checked by tests in the same release. The rest of 5a (FR7 to FR24: what a restore covers, and the drill on a scratch pair) was built in `0.1.0-alpha.25` and run once on a host (see the alpha.25 record). Slices 5b, 5c and 5d are in outline, pending the decisions listed under each.

Slices: 5a (full-stack restore) covers FR1 to FR24, and FR25 to FR33 for the backups the node holds (decision Q6); 5b (vault sync) covers VS1 onwards; 5c (per-member graph projection) covers VG1 onwards; 5d (governed ontology proposals) covers OG1 onwards. Each slice merges on its own.

Cases marked **tests** are automated (`cargo test` on the crate named). **e2e** runs real binaries on loopback with the stand-in container engine. **host** needs a host run and is recorded under `docs/evidence/step-5/`. The host rows FR7 to FR33 were run once on 14 December 2026 on a throwaway pair of nodes, and each row's result (SHOWN, PARTLY, NOT RUN or FAIL) is in the [alpha.25 record](../evidence/step-5/alpha25-host-run.md#alpha25-results); FR13 failed as released ([issue #115](https://github.com/DreamLab-AI/stratum/issues/115)). Rows without a result there were not run on a host. FR6 is marked **tests (controller)**: it runs two real controllers with real signers and an in-process relay inside one test process, not the `stratum-e2e` binaries.

## Decision record

Taken on 13 December 2026 by the operator's standing instruction to follow the recommendations. Q5 and Q7 shape slice 5a; the others are recorded here and their work belongs to later slices.

| # | Question | Decision | Where it lands |
|---|---|---|---|
| Q1 | Is a member's memory database the node's to back up, or the member's to export? | The node's: a documented per-member dump and restore step, with RVF kept for members' own exports. | FR13: [`deploy/stratum-memory-backup.sh`](../../deploy/stratum-memory-backup.sh) and the [deploy guide](../../deploy/README.md#back-up-the-members-memory-databases), written and not run on a host |
| Q2 | Widen `PodPath` to percent-encoded names, or map names in the client? | Map names in the client for 5b. `PodPath` and the gate's grammar stay as they are. | 5b |
| Q3 | One paired VisionClaw for the node, or one per member? | One per member first. | 5c |
| Q4 | Is Stratum a mutation owner of the formal corpus? | No. Stratum proposes; the existing single writer applies (D16). | 5d |
| Q5 | How is the restore hold released? | Only by an explicit, audited, administrator-signed release with an `operation_id`. A configuration apply no longer clears it. The hold survives a restart until released. | FR4, FR5 |
| Q6 | Should the node delete backups? | A `stratum backup list` and `stratum backup delete`, or a documented host command. | 5a: FR25 to FR33 (built in the release after `0.1.0-alpha.24`, after the hold slice) |
| Q7 | Is R16 (Git marks, Blocktrails, owner rollback) in Step 5? | No. It is moved out of this step (see the table below). | not in this contract |

Two consequences of Q5 are decided here and not left to the operator at the keyboard:

- **A restore recorded before this release keeps its earlier rule.** Its `node.restored` record carries no `hold` marker, so the next configuration apply, or the release, ends its hold. An upgrade never holds a node again that an apply had already released.
- **The release cannot see whether the original node is running.** Neither the signer nor the relay shows who else holds a subscription for an identity (a gift wrap's outer key is fresh each time). The release therefore does not check, the guide says so, and stopping the original first is the administrator's duty. The audit record, signed by the administrator, is the evidence that the decision was made.

## What this delivers, and what it leaves out

| Left out | Why, or where it goes |
|---|---|
| Restoring a live node in place without an operator's schedule | FR24 is run only when the operator chooses to stop a node. |
| Backing up workspace slots | Workspaces are scratch storage; slot markers and quarantine protect a restored node ([Step 3b](step-3b.md)). |
| Secret values in a backup | By design ([Step 4f](step-4f.md)); a restored node marks them `missing`. |
| Pod history, marks and owner rollback (R16) | Not part of Step 5 (Q7). It needs a pod server build with history, which none of 5a to 5d needs. It is its own later slice after Step 5 ([roadmap](../design/roadmap.md), [scope](../design/scope.md)). |
| Detecting a second node with the same identity | Not detectable from the node (see the decision record). The release is the administrator's decision. |
| An Obsidian plugin; a node-side sync adapter | 5b is a member-side command. |

## Terms

- **The hold**: the state of a node restored from a backup and not yet released, reported by `/readyz` as `restored: true` and by `stratum status`.
- **The release**: `POST /api/v1/restore/release`, `stratum federation release-hold`. One `node.restore_released` audit record.
- **The original**: the node whose backup is restored.
- **Scratch pair**: two disposable nodes with fresh identities and a LAN relay, on internal networks only.

## 5a: the hold

| # | Expectation | Checked by |
|---|---|---|
| FR1 | While the hold is on, or while `federation.egress_enabled` is false, the controller opens no relay connection of any kind: no publish and no subscription, for any peer. A relay subscription is an outbound connection. | tests (controller): `relay::fr1_fr3_a_held_node_dials_no_relay_and_a_released_one_does`, `relay::fr1_a_node_with_egress_off_dials_no_relay`; the subscriptions, the outbox and the memory routes share one expression (`Runtime::federation_allowed`); the inbound wrap checks the hold only (see the deviation table), and is shown by FR2 |
| FR2 | While the hold is on, a wrap that reaches the controller by any path is dropped before the signer is asked to unwrap it, and no inbox, deduplication or audit row is written for it. | tests (controller): `hold::fr2_a_wrap_is_dropped_while_held_and_taken_once_after_the_release` shows no inbox row and no audit row while held, and one commit of the same wrap after the release; it does not count signer calls, so "the signer is not asked" rests on the check being the first statement of `receive`. A defensive check also drops a wrap that is waiting for an unavailable signer once the node is held (`federation::signer_tests::a_wrap_held_for_the_signer_is_dropped_once_the_node_is_held`); production does not reach it, because the hold cannot come on while the node runs (a restore takes the state lock and is offline). |
| FR3 | When the hold is released, subscriptions to trusted inbound peers start within one poll interval (2 seconds, usually at once on the wake the release sends), and queued outbound deliveries resume, both only when `federation.egress_enabled` allows them. | tests (controller): `relay::fr1_fr3_a_held_node_dials_no_relay_and_a_released_one_does` (a dial after the release), `relay::fr1_a_node_with_egress_off_dials_no_relay` (egress on starts the dial); outbound delivery after the release is in FR6 (a message queued after the release is delivered; a row queued before the restore and still waiting is not tested separately: it goes through the same worker) |
| FR4 | The hold is released only by an administrator-signed request with an `operation_id` that writes one `node.restore_released` audit record naming the restore it ends, and survives a restart and a configuration apply until then. Replaying the request changes nothing and returns the stored answer; a node that is not held answers 409; another signer, or a body naming another node, is refused. A restore recorded before this contract keeps its earlier rule (an apply, or the release, ends it). | tests: `hold::fr4_an_apply_and_a_restart_leave_the_hold_in_place`, `hold::fr4_the_release_is_signed_audited_replayable_and_lasting`, `hold::fr4_a_release_resent_after_a_second_restore_is_refused_not_replayed` (the same signed event, resent after a second restore, answers 409, not the stored 200), `hold::a_restore_from_before_step_5_is_still_ended_by_an_apply_or_a_release` (controller); `federation::tests::*` (store: the derivation, replay, binding to the restore, the administrator, no forged record); `restore_hold::fr4_release_hold_sends_one_signed_request_naming_the_node` (client) |
| FR5 | `stratum status` shows the hold and says that federation and memory answers are held, and how the hold ends. A node that is not held, or does not report it, prints nothing of it. | tests (client): `restore_hold::fr5_status_shows_the_hold_and_what_it_holds` |
| FR6 | Two nodes, A and peer B, on an in-process relay: A is backed up, stopped and restored; while held, the relay records no connection from A (a counting forwarder in front of the relay is the only path A has), what B sends waits at the relay and A takes none of it, and A queues nothing; after the release, A takes what waited, A's new message is accepted by B, and a wrap captured before the backup, delivered to B again, is refused by B's deduplication. | tests (controller, two nodes and an in-process relay): `relay::fr6_a_restored_node_stays_off_the_relay_until_released` |

## 5a: what the restore covers

| # | Expectation | Checked by |
|---|---|---|
| FR7 | `verify-restore` with another node's DID exits 1 naming both; with the right DID it challenges the node key and every application key and prints every installation. | tests (existing), host |
| FR8 | The restored membership equals the backup's; a suspension made after the backup and re-applied before the gate starts is `enforced` once the gate runs. | e2e, host |
| FR9 | A member's private pod file read through the restored gate has the same SHA-256 as before the backup; an unsigned read is 401. | host |
| FR10 | On a restore onto a fresh signer, a live installation's required secret reads `missing` with exactly one `secret.lost`; after the member sets it, the next scheduled occurrence runs one job, which reads the secret over its lease socket. | e2e (existing SJ65), host |
| FR11 | An installation resumes only by its owner's signed `resume`; a calendar schedule starts from the resume, and nothing earlier runs. | tests (existing), host |
| FR12 | A slot whose marker matches the restored assignment is kept for its owner; a slot whose marker is missing or names someone else is quarantined, and a quarantined slot is never mounted until wiped. | e2e (existing 3b-3), host |
| FR13 | Memory: the per-member database is restored by the documented step, and a federated read under a restored grant returns a restored entry after the release; or, if the decision is that members export, the guide says plainly that a restore brings back no memory. Decided (Q1): the node dumps and restores; the procedure, its commands and what it does and does not cover are in [Back up](../../deploy/README.md#back-up-the-members-memory-databases), [Restore](../../deploy/README.md#restore-the-members-memory-databases) and [what a dump covers](../../deploy/README.md#what-a-memory-dump-covers-and-what-it-leaves-out); its script is shellchecked and tested with a fake `docker` and `age` (`stratum-memory-backup-test.sh`). Not run on a host. | host |
| FR14 | The deploy guide lists every host file a full restore needs (units, environment files, instance files, gateway configuration and key files, hub and sidecar files, project mounts file, relay certificate and key, federation CA), marking which hold secrets. Written: [the table](../../deploy/README.md#host-files-a-full-restore-needs-that-no-backup-holds), with each default path taken from the repository's own docs and "set by the operator" where it names none, and the parts left out on purpose. | review |
| FR15 | `stratumd audit verify` passes on the restored node, and its chain extends the backup's checkpoint. | tests (existing), host |

## 5a: backups the node holds

The node makes backups and, until this slice, never listed or deleted them: each stays in the state volume with every pod in it. `stratum backup list` and `stratum backup delete <name>` are the administrator's. The names below mean exactly the names the node gives a published backup: `backup-<Unix time>-<8 lowercase hex digits>`, the time written without a leading zero.

| # | Expectation | Checked by |
|---|---|---|
| FR25 | `GET /api/v1/backups` (administrator-signed) lists the finished backups in the backup directory, newest first, each with its name, creation time, format version, audit checkpoint, total size in bytes and whether its signed manifest verifies for this node (signature, purpose, format and node, as `stratumd restore` checks them; the file hashes are not checked, because a pod archive can be very large). A manifest that is altered, missing or a link is listed as not verifying, with a null format and checkpoint. The answer carries no recipient, key or secret. A staging directory, a deletion begun, an archive, a link, a file and any other name are not listed. | tests (controller) |
| FR26 | Only the administrator lists or deletes: a stranger, a member, a steward, an unsigned caller and a request naming another node are refused (403 or 401) and remove and record nothing. `POST /api/v1/backups/delete` (body: `node`, `operation_id`, `name`) writes exactly one `backup.deleted` audit record naming the directory and the backup's checkpoint (`unknown` when its manifest cannot be read). A resend answers from the store byte for byte, whether it is the same signed request or the same operation under a new signature, and deletes and records nothing more. The operation ID cannot be reused for another backup (409). A resend of a finished deletion under a new signature is answered from the store even while a backup runs: it needs no backup claim (that claim is taken only once the replay and administrator checks have passed). | tests (controller) |
| FR27 | A well-formed name no backup has is 404, including a new operation for a backup already deleted; neither writes a record. One record per backup, always: one deletion of a name runs at a time, on a node with pods and on one without (a second, under any operation ID, is 409 and writes nothing); and a new operation that finds a tombstone whose `backup.deleted` record already exists finishes the removal, writes no second record and answers 404 naming the record that holds the deletion (`audit record N`); a resend of that new operation is a plain 404 (`no backup of that name is held`), because nothing is stored under it. Something already gone while it is removed is success. The same signed request sent again after a stop that followed the record is answered by event ID and also finishes the removal. | tests (controller) |
| FR28 | A name that is not exactly a name the node gives a published backup is 400 before the filesystem is touched: empty, `.`, `..`, a slash or a NUL anywhere, an absolute or relative path, a staging name (`.staging-`), a deletion name (`.deleting-`), an archive name, a leading zero, a time above 64 bits, upper-case hex, over-long. The name is never joined to the backup directory unchecked. | tests (controller, unit) |
| FR29 | Deletion never follows a symbolic link. An entry that is a link, a dangling link or a file is refused with 409 and what a link points at is untouched. Inside a backup, a link is unlinked and not followed, at any depth. Everything is opened and removed relative to a descriptor for the backup directory (`openat` with `O_NOFOLLOW`, `statat` with no-follow, `unlinkat`), never from a path string; the tests cannot tell the `O_NOFOLLOW` at open from the no-follow `statat` before it, so the property rests on both together. A tree of any depth is removed, iteratively with a bounded number of open descriptors (no recursion, no depth limit), so a deletion cannot commit its record and then fail to remove the files; a directory on another device inside a backup (a mount point) is not entered, the removal stops with an error and leaves what it has not reached (not tested: it needs a mount). The listing walks to a bounded depth and shows `size_bytes` as null for a tree it cannot read in full (too deep, another device, unreadable). Sizes count a file with two hard links twice. | tests (controller, unit) |
| FR30 | A backup being written is not listed and cannot be deleted. While a backup or an archive runs on a node with pods, a delete is 409 (it takes the claim a backup takes, after the replay and administrator checks); on a node without pods a backup holds the controller's lock for its whole run, so a delete made meanwhile waits for it and then runs. The running backup finishes whole and can be deleted afterwards. The list and the size walk run outside the controller's lock and are not bounded in the number of entries; an operator restore reading a backup while it is deleted fails. | tests (controller, with and without pods) |
| FR31 | The order is: name claim, replay check, administrator check, on a node with pods the backup claim, rename of the backup to `.deleting-<name>` (a name no listing shows), the audit record and the stored response in one store transaction, then removal of the tree. **A crash** between the rename and the commit leaves an intact, unlisted, unrecorded backup: the next deletion of that name (the same operation or any other) records it and removes it, and the next start puts it back as a backup, because nothing recorded its deletion. A crash after the commit leaves the record and an unlisted tombstone: the same operation sent again answers from the store and removes it; a new operation finishes the removal and writes no second record (FR27); the next start removes it. **A failure that is not a crash** (the sync of the backup directory, the audit append, the stored response or the commit fails after the rename) rolls the transaction back and renames the backup back, so it stays listed and unrecorded; if the rename back fails too the error says the backup is held as `.deleting-<name>` and that the same request should be sent again. A half-removed backup is never listed. The start-up recovery runs only in a backup directory this user owns that others cannot write to, as the staging sweep does. A backup and a `.deleting-<name>` of the same name together cannot arise from the node's own steps (the name is never reused); if a copy put back by hand makes it, the delete is 409 with a message saying to remove the `.deleting-` directory from the host. Looking for an existing record reads the audit chain from the start, which is slow only for a very long chain and only in the rare delete that meets a tombstone. | tests (controller) |
| FR32 | A restore hold blocks neither the list nor the delete. | tests (controller) |
| FR33 | `stratum backup list` prints one line per backup and says plainly when a manifest does not verify. `stratum backup delete <name>` asks first (`-y` skips it), sends one signed request naming the node, the operation ID and the name, and prints the audit record; a bare `stratum backup` still makes a backup. | tests (client) |

## 5a: the drill on a scratch pair

| # | Expectation | Checked by |
|---|---|---|
| FR16 | Before anything starts, every product network of both scratch nodes is internal, egress is off, and an active probe from inside reaches nothing beyond the scratch relay. | host |
| FR17 | The original is stopped, shown by its container list and by the relay seeing no connection from its key, before the restored node starts. | host |
| FR18 | With the gate and federation overlay up and the hold on, the relay records no connection from the restored node and no `federation.*` audit record is written. | host |
| FR19 | After the release, the restored node federates as the same DID: one message each way is accepted, a replayed wrap is refused, and the peer reads a restored memory grant. | host |
| FR20 | A member's scheduled job runs again after resume (FR10, FR11) on the restored tenant side. | host |
| FR21 | No secret value, `age` identity, key or password appears in any log of any scratch container, the host journal for the run, or the evidence record (a planted canary value is searched for and not found). | host |
| FR22 | Clean-up leaves no scratch container, volume, network or input directory, and no backup the drill made. | host |
| FR23 | The evidence record holds counts, modes, exit codes and refusal reasons only: no host names, addresses, identifiers, DIDs, digests or hashes of values. | review |
| FR24 | On a node the operator chooses to stop: the node is backed up, stopped, its volumes replaced from the backup in place, and FR7 to FR15 hold, with the original never running beside it. | host (operator-scheduled) |

## Where this differs from the design

| The design said | What was built | Why |
|---|---|---|
| Gate `receive` on "the hold, or egress off" through one helper at all four call sites. | The subscriptions, the outbox and the memory routes use `hold or egress off`; `receive` (an inbound wrap) uses the hold only. | With egress off and no hold, a node still takes a wrap handed to it (tests of Step 4e depend on it). Egress off stops the node dialling a relay, so on the relay path nothing arrives; the wrap path is closed for a held node, which is what FR2 asks. |
| A release in one store function guarded by the hold. | The release is bound to the restore record it ends, and a resend after the release still finds its answer. | A backup taken after a release and restored later is held again, and the old operation cannot release it. |

## Changes to earlier contracts

- **Step 4e, MG18.** On a held node a federated memory request is dropped before the signer opens it, so it is no longer counted as a refusal with reason `egress` there. See [Step 4e](step-4e.md#changes-to-earlier-contracts).
- **Step 4a.** A relay subscription needs `federation.egress_enabled`. A node with it off and a CA file used to subscribe to each trusted inbound peer's relay; it no longer does. Upgrade note in [deploy/README.md](../../deploy/README.md#notes-for-010-alpha25-unreleased).
- **Step 1 (restore).** `/readyz` `restored` is true from a restore until the release, not until the next apply. Restores recorded before this contract keep the old rule.

## 5b: vault sync (outline; rows after the path decision)

A member mirrors a local folder that Obsidian edits into their own pod with a client command signed by their own key: conditional `PUT` and `DELETE` only, conflicts kept for the owner, a revision manifest written last. No node change unless the pod path grammar is widened (decision Q2: it is not). Seed rows: two members with identical note names see only their own (R17); an offline conflict keeps both versions; a delete and a rename survive a reconnect; a sync interrupted midway leaves the last complete revision visible; another member's key cannot write the vault.

## 5c: per-member graph projection (outline; rows after the topology decision)

A member's graph projection is built only from that member's complete vault revisions, is reachable only through that member's sockets, holds no pod credential, and is rebuilt from the pod alone. Seed rows from R17: each member sees only their own links, attachments, query results and subscriptions; asserted and inferred facts are shown apart; projection lag is reported.

## 5d: governed ontology proposals (outline; rows after the forum contract carries the base revision)

A member proposes one disclosed fact with pinned evidence; the forum's own administrators decide; the corpus's single writer applies. Seed rows from R18: a proposal-only actor cannot apply; a denied, replayed, expired, altered or stale proposal produces no write; peer trust, node membership, the node administrator and stewards confer no approval; no private vault body is posted to a relay by default.
