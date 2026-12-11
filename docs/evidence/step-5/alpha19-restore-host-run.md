# Step 5: restore of a node's state, keys and pods, one host run at `0.1.0-alpha.19` (11 December 2026)

One host, the one in the [Step 4f `0.1.0-alpha.19` record](../step-4f/alpha19-host-run.md): rootless Docker with two daemons (a node daemon and a tenant daemon). One run of each case below, by one person; nothing was re-run. The node under test was live at `0.1.0-alpha.19`, and two armed calendar installations (the SJ211 pair in that record) had to stay undisturbed.

**This is not the roadmap's "full-stack restore test".** It is one part of it: a backup of the node's state, keys and pods was taken, restored into a separate scratch project, verified and compared with the live node. The restored node was never started. What a full test would still need is listed at the end.

The values below are counts, modes, exit codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, container, installation, member, backup and lease identifiers, DIDs, image digests, and any value or hash of a value. No secret value was copied from the host's output. The scratch project was named `<live>-rs`, where `<live>` is the live node project's name.

## What was run

1. **Before.** The ids, start times and restart counts of the live node project's 6 containers and the tenant runner were recorded, with the two armed installations' rows (state, owner, zone, cron, missed policy, paused flag, revision) and a path, size and checksum listing of the live pods tree (274 files).
2. **Backup.** `stratum backup` with the operator key, against the running node, as [the deployment guide's "Back up"](../../../deploy/README.md#back-up) says. Nothing was stopped. It was encrypted to the node's existing `backup.age_recipients` (2 configured); no configuration was changed.
3. **Restore.** The `restore` profile service was run into a **separate compose project** (`-p <live>-rs`) with **fresh volumes** for `state`, `keys` and `pods`, on the same image ids as the live node and signer. It used a scratch env file copied from the live one, with the runner and lease bridge directories replaced by scratch ones and the published ports changed so that none matched the live node's. The restore input was built as the guide lays it out, handed to the rootless daemon's mapped user from inside a container.
4. **Verify.** Only the scratch project's **signer** was started. The scratch project's two outward networks (`node-edge` and `gate-edge`) were made internal with an overlay file, and no port was published. `verify-restore` was run with the guide's flags.
5. **Compare.** The restored store (read from a copy) and pod tree were compared offline with what live held just before the backup.
6. **Refuse.** The restore service was run a second time into the now non-empty volumes.
7. **After.** The live node project and the tenant runner were read again. The scratch project was removed (`down -v`), with its input, env file, overlay and bridge directories.

## Cases

The run printed 25 result rows: 18 PASS and 7 INFO, none FAIL. They are listed here one for one, with the run's own case ids. A **control** is a deliberately altered input or a deliberately wrong assertion that the same check had to catch. Where the table names a control, the output shows it; **rows with no control named had none in the output**, and they are the backup, the restore, the image comparison and the before-record.

| Case | Result | Observed |
|---|---|---|
| RS-preflight | PASS | The deployment file was identical to the release tag's. The node and signer image tags were the ones the live node ran. The identity was present at mode 600. Disk needed 1,080 MB and the host had far more. **Control:** the node and signer images are detected as different from each other. |
| RS2-images | PASS | The scratch project ran the same image ids as the live node and signer containers. No control. |
| RS-before | PASS | 7 containers recorded (6 in the node project, 1 runner), 2 armed rows, the live pods tree listed. No control. |
| RS1 | PASS | `stratum backup` exited 0 with the node and gate up and nothing stopped. The node's state volume gained one backup directory (5 before, 6 after) holding 5 files, 39,389,740 bytes in all, each at mode 600: the manifest, the node key, the pod archive, the store and the configuration. The pod archive had 285 entries; the keystore was sealed to the signer's 2 recipients. No control. |
| RS1-identity | INFO | The backup was encrypted to the node's existing `backup.age_recipients` (2 configured), and no configuration was changed. The identity that opened it had been added to both recipient lists at alpha.18. Whether the signer's export recipients still held it was proved only by the restore opening the keystore (RS2). |
| RS2 | PASS | Exit 0. The three volumes were created fresh (0 existed before, 3 after). The keystore export opened with the signer identity, and the store, configuration and pod archive with the backup identity. Nothing else of the scratch project was running. No control. |
| RS2-members | PASS | The restore printed 7 `member <did> <state> generation <n>` lines, identical to the live membership recorded just before the backup. **Control:** an altered list is detected by the same comparison. |
| RS3 | PASS | Before and after, only the scratch signer ran: no node, gate, pod or proxy, no published port, nothing listening on the scratch ports. **Control:** the assertion flags a second service and a published port. `verify-restore` exited 0 with the guide's flags and printed the node DID as verified, the checkpoint as extending the backup's, 7 members, 13 installations and 13 installation records. **Control:** the same command with another node's DID exited 1 with `signer holds node did …, not the expected did …`. |
| RS5 | PASS | The restore service, run again into the now non-empty volumes (scratch signer stopped first), exited 1 with `restore refused: destination is not an empty directory` and changed nothing: the store's checksum and the 299-entry count of the three volumes were unchanged. The same command and input had exited 0 on fresh volumes (RS2); that pair is the only comparison. |
| RS4-schema | PASS | Live 10, restored 10. **Control:** an altered copy of the restored dump is detected. |
| RS4-members | PASS | 7 live (3 active, 4 removed) and 7 restored; none only on one side, none changed. **Control:** as above. |
| RS4-installations | PASS | 13 installation rows and 4 application rows on each side; none only on one side, none changed. **Control:** altered copies detected for all three comparisons (applications, installations and the installation count). |
| RS4-armed | PASS | The 2 armed calendar installations are in the restored store with the same state, owner, zone, cron, missed policy, paused flag and revision as live. The scheduler's cursor is reported, not compared; no cursor moved forward and the job count was 16 on both sides. **Control:** a changed zone on one of them is reported. |
| RS4-appkeys | PASS | 13 application keys live and 13 restored, with the same (key, installation, owner, destroyed) tuples. Of the 13, 3 were undestroyed and every one of those 3 is disabled with reason `restore` in the restored store; 10 were destroyed. Live holds 3 undestroyed keys, none with that reason. **Control:** the check catches a live undestroyed key that lacks the reason. |
| RS4-egress | PASS | 9 consent rows live (7 installation, 2 application) and 7 and 2 restored; no differences. **Control:** an altered copy is detected. |
| RS4-secrets | PASS | 6 recorded secret names live and 6 restored, the same set, in the same states. Rows only; see RS4-secrets-missing. **Control:** an altered copy is detected. |
| RS4-secrets-missing | INFO | **Not run.** See "What was not run". |
| RS4-pods | PASS | 274 files on each side, same path, size and checksum; nothing only on one side, nothing changed. **Control:** a copy with one checksum changed and one line dropped was reported as exactly those two differences. |
| RS4 | PASS | The summary row: every compared part above passed, and 0 categories differ. The secrets' `missing` marking is not run. |
| RS-after | PASS | The live node project and the tenant runner had the same container ids, start times and restart counts as before (7 containers). **Control:** an altered copy of the record is reported as different. The 2 armed rows were unchanged (no cursor moved; jobs 16 before and after), and the node's readiness report said ready. |
| RS4-window | INFO | Between the pre-backup snapshot and the end of the run, 0 of the compared categories changed on live. Job and lease rows and audit records move on a live node and are not compared. |
| RS1-left | INFO | The backup the test took is left in the node's own backup directory (the state volume's `backups/`). The test did not remove it. |
| RS-doc-env | INFO | See the findings. |
| RS-doc-project | INFO | See the findings. |
| RS-doc-chown | INFO | See the findings. |

## Expected differences

- **Restored application keys are disabled with reason `restore`.** In the restored store the 3 undestroyed keys had it and the live ones did not. The guide says "every restored application key"; the output shows it for the undestroyed keys, and the 10 destroyed keys keep their withdrawal reason.
- **Leases and jobs.** The run's note is that job and lease rows differ by design: a restore requeues or fails jobs and expires every lease. The counts were 16 and 16 on each side; the rows were not compared.
- **Audit tail.** The backup's checkpoint was record 23,141 and the restored store's tail is 23,146: the restore appends its own records, and `verify-restore` checks the restored tail against the backup's.
- **Fields the live node rewrites** (a member's pod bytes, measured time and generation, and an installation's schedule cursor) are not compared.

## What was not run

- **The restored node was never started.** It has the live node's identity, and two nodes must not run with one. So whether a restored node marks the recorded secrets `missing` (the node does that only when it runs) was **not run**; only the 6 names and their states in the store were compared. Nothing here shows a restored node serving a member, the gate starting, federation, jobs resuming, or an installation's schedule running again.
- **No tenant side.** No workspace slot, no runner, no tenant volume or job image was restored or checked. The runner was only observed unchanged on the live host.
- **No restore of the live node itself.** The restore went into a scratch project; the live volumes were only read.
- **No suspension or removal was re-applied** after the restore, and the gate was not started.
- **The `sudo chown` form and the `nsenter` variant** the guide gives for the restore input were not tried on this host.
- **The guide's commands without `--env-file`** were not tried (see the findings).
- **One host, one run, rootless Docker only.** No rootful host.

## Findings

| Finding | What the run shows |
|---|---|
| **A separate project needs its own env file.** | The deployment file aborts any command while `STRATUM_RUNNER_BRIDGE` or `STRATUM_LEASE_BRIDGE` is unset (read from the file; the commands without them were not tried). The scratch env file was the live one with those two bridge directories replaced by scratch ones and the published ports changed, so that none was the live node's. The guide's closing line for a separate project (`-p <name>`, skip step 1) did not say so. |
| **`run node verify-restore` attaches to the node's networks.** | The one-off node container joins `node-pod` and `node-edge`. The test made the outward networks internal with an overlay so it could not reach out. The guide did not say this. |
| **Step 1 as written would remove the live volumes.** | `docker volume rm stratum_state stratum_keys stratum_pods` names the default project. On this host the live project had that name. For a restore into a separate project, step 1 is skipped, but a reader who ran it would have removed the live node's volumes. |
| **Listing backups tars every backup.** | The guide's listing (`docker cp … - \| tar -tf -`) streams the whole backups directory to list its names. The test listed the volume's `backups/` directory from the host instead. |
| **Rootless: who may own the restore input.** | The in-container `chown` handed the input to the daemon's mapped user (checked by `stat` on the host). It can only act on files that user owns, since other files are unmapped in the daemon's user namespace; that is from the user-namespace rules and was observed only in this form, with the input built as that user. The `sudo chown` form and `nsenter` variant were not tried, so this record does not say they fail. |
| **The image tag in the guide's rootless examples is unpinned** (`alpine:3`). | The run used `alpine:3` from the host's local images and pulled nothing. |
| **Backups stay.** | The backup the test took is still in the node's backup directory. |

The README changes these findings support are in the same pull request as this record.

## What remains for a full-stack restore test

- Start a restored node on a host where the original is **stopped or gone**, so the identity is not doubled, and show it serving: setup state, a member through the gate, a pod read, federation, and the node marking secrets `missing` as it should.
- Restore the tenant side: workspace slots (and their quarantine after a restore), the runner and the job images; show a scheduled job running again after the restore.
- Re-apply a suspension and a removal made after the backup, then start the gate.
- Restore in place on a live node's own volumes (SJ72 was a scratch-project restore at alpha.18, and this was again one).
- Run it on a rootful host, and with the `sudo chown` and `nsenter` forms.
