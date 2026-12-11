# Step 5: restore of a node's state, keys and pods, and a restored node started in isolation, host runs at `0.1.0-alpha.19` (11 December 2026)

One host, the one in the [Step 4f `0.1.0-alpha.19` record](../step-4f/alpha19-host-run.md): rootless Docker with two daemons (a node daemon and a tenant daemon). Part 1 was one run of each case below, by one person; nothing in it was re-run. Part 2 says how many attempts it took. The node under test was live at `0.1.0-alpha.19`, and two armed calendar installations (the SJ211 pair in that record) had to stay undisturbed.

**This is not the roadmap's "full-stack restore test".** It is two parts of it, in two runs:

- **Part 1** (the first run, below): a backup of the node's state, keys and pods was taken, restored into a separate scratch project, verified and compared with the live node. The restored node was never started.
- **[Part 2](#part-2-the-restored-node-started-in-isolation)** (a later run, four attempts): the same sequence again, then the restored node, its pod server, gate and proxy were started in the scratch project with no route out, and read.

What a full test would still need is listed at the end. Where Part 1 says the restored node was never started, that was true of that run only.

The values below are counts, modes, exit codes and refusal reasons. The record leaves out host names, user names, addresses, numeric user IDs, host paths, container, installation, member, backup and lease identifiers, DIDs, image digests, and any value or hash of a value. No secret value was copied from the host's output. The scratch project was named `<live>-rs`, where `<live>` is the live node project's name.

## Part 1: restore, verify and compare

### What was run

1. **Before.** The ids, start times and restart counts of the live node project's 6 containers and the tenant runner were recorded, with the two armed installations' rows (state, owner, zone, cron, missed policy, paused flag, revision) and a path, size and checksum listing of the live pods tree (274 files).
2. **Backup.** `stratum backup` with the operator key, against the running node, as [the deployment guide's "Back up"](../../../deploy/README.md#back-up) says. Nothing was stopped. It was encrypted to the node's existing `backup.age_recipients` (2 configured); no configuration was changed.
3. **Restore.** The `restore` profile service was run into a **separate compose project** (`-p <live>-rs`) with **fresh volumes** for `state`, `keys` and `pods`, on the same image ids as the live node and signer. It used a scratch env file copied from the live one, with the runner and lease bridge directories replaced by scratch ones and the published ports changed so that none matched the live node's. The restore input was built as the guide lays it out, handed to the rootless daemon's mapped user from inside a container.
4. **Verify.** Only the scratch project's **signer** was started. The scratch project's two outward networks (`node-edge` and `gate-edge`) were made internal with an overlay file, and no port was published. `verify-restore` was run with the guide's flags.
5. **Compare.** The restored store (read from a copy) and pod tree were compared offline with what live held just before the backup.
6. **Refuse.** The restore service was run a second time into the now non-empty volumes.
7. **After.** The live node project and the tenant runner were read again. The scratch project was removed (`down -v`), with its input, env file, overlay and bridge directories.

### Cases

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

### Expected differences

- **Restored application keys are disabled with reason `restore`.** In the restored store the 3 undestroyed keys had it and the live ones did not. The guide says "every restored application key"; the output shows it for the undestroyed keys, and the 10 destroyed keys keep their withdrawal reason.
- **Leases and jobs.** The run's note is that job and lease rows differ by design: a restore requeues or fails jobs and expires every lease. The counts were 16 and 16 on each side; the rows were not compared.
- **Audit tail.** The backup's checkpoint was record 23,141 and the restored store's tail is 23,146: the restore appends its own records, and `verify-restore` checks the restored tail against the backup's.
- **Fields the live node rewrites** (a member's pod bytes, measured time and generation, and an installation's schedule cursor) are not compared.

### What was not run

- **The restored node was never started.** It has the live node's identity, and two nodes must not run with one. So whether a restored node marks the recorded secrets `missing` (the node does that only when it runs) was **not run**; only the 6 names and their states in the store were compared. Nothing here shows a restored node serving a member, the gate starting, federation, jobs resuming, or an installation's schedule running again.
- **No tenant side.** No workspace slot, no runner, no tenant volume or job image was restored or checked. The runner was only observed unchanged on the live host.
- **No restore of the live node itself.** The restore went into a scratch project; the live volumes were only read.
- **No suspension or removal was re-applied** after the restore, and the gate was not started.
- **The `sudo chown` form and the `nsenter` variant** the guide gives for the restore input were not tried on this host.
- **The guide's commands without `--env-file`** were not tried (see the findings).
- **One host, one run, rootless Docker only.** No rootful host.

### Findings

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

## Part 2: the restored node started in isolation

A later run on the same host, against the same live node, still at `0.1.0-alpha.19`. It repeats Part 1 (a fresh backup, a restore into a scratch project, `verify-restore`, the offline comparison), then starts the restored node. The scratch project was again `<live>-rs`.

**Only the run's own checks changed between attempts. Nothing in the product changed.** The run was made four times:

1. **Attempt 1 stopped before starting anything.** Its isolation check rejected the scratch signer being on Docker's `none` network, which means no network at all. That is isolated, so the check was corrected to accept it. Result: 1 FAIL, and the rows that depend on it were reported NOT RUN.
2. **Attempt 2** passed the isolation check and started the restored node and pod server. Its port check did not understand Docker's range form for two adjacent loopback ports (`17590-17591`), and reported the start as failed. The check was corrected. Result: 1 FAIL.
3. **Attempt 3** ran the whole sequence. It had two wrong expectations, both in the test:
   - It expected every recorded secret to become `missing`. All 6 recorded secrets belong to withdrawn installations, and the controller checks the secrets of live installations only (see [What was not seen](#what-was-not-seen)). The case is now reported as not exercised (INFO).
   - It read a member's pod file that turned out to be a pod-server sidecar file (`*.acl.meta.json`). The read was refused (exit 12, `forbidden`). The file picker now skips sidecar files.
4. **Attempt 4** is the one described below. It has no FAIL.

In every attempt the live node project and the tenant runner kept the same container ids, start times and restart counts, the two armed calendar installations' rows were unchanged, and cleanup left no scratch containers, volumes or networks.

**Each attempt left one backup directory in the live node's `backups/` folder.** That is four directories from these attempts, on top of the one Part 1 left. The deployment guide gives no command that deletes a backup, and the test did not delete them. The operator has to remove them.

### What was done in the final attempt

1. **Before.** The live node project's 6 containers and the tenant runner (7 in all) and the two armed calendar installations' rows were recorded, as in Part 1. The live pods tree was hashed (274 files).
2. **Backup, restore, verify, compare.** As in Part 1. The backup held 5 files, 39,418,289 bytes, each at mode 600; its pod archive had 285 entries. The restore printed 7 members, identical to the live list. `verify-restore` exited 0 and listed 13 installations. The offline comparison found 0 differing categories, and the restored pods tree matched live on all 274 files.
3. **Isolation checks, before the start.** The scratch project's rendered configuration, the daemon's own network flags, the running containers' mounts and networks, its published ports and an active probe from inside it were checked. The probe made 108 probes (to the live node, the runner side, the federation peers, the Docker bridge gateways on four ports and the internet). 102 were attempted and failed, 6 were not attempted, and none opened.
4. **Start**, in the guide's order: the signer, then the node and pod server, then the gate, then the proxy. The guide's start steps did not name the proxy; it was started after the gate (see Findings). One extra container, a relay, published two loopback ports so the test could reach the gate from the host.
5. **Reads through the scratch gate** (below), then the same isolation checks again with everything running.
6. **After.** The live node and runner were read again, and the live audit trail was checked for any record the scratch run could cause. The scratch project was removed (`down -v`), with its input, env file, overlay and bridge directories.

### Cases

The final table has 40 rows: **31 PASS, 9 INFO, 0 FAIL, 0 NOT RUN.** Two of the INFO rows record what was not exercised (the secrets marking, and the three parts listed under "Deliberately not run"). A **control** is a deliberately altered input or wrong assertion that the same check had to catch. Where a row names none, it had none in the output.

17 rows are the Part 1 cases again, in the same form (RS-preflight, RS2-images, RS-before, RS1, RS2, RS2-members, RS3, the nine RS4 rows, and RR-setup, which restates them). They all passed. The rest are below:

| Case | Result | Observed |
|---|---|---|
| RR-isolated-pre, RR-isolated-end, RR-isolated | PASS | Before the start and with everything running: every product network internal (rendered config and the daemon's flag), 30 runtime checks with no problem, the only published port mappings on loopback and on the scratch numbers, and 0 of 108 probes open (102 attempted and failed, 6 not attempted). Controls: a live container, a non-internal edge network, a node on all interfaces and a listener on a scratch network are each reported; a probe of a listener on the scratch node's own network does open. |
| RR-membership | PASS | The member list on the scratch node (7 members, capacity 3 of 10 used) equals the live node's line for line, and equals what the restore printed. Control: an altered copy differs. So nothing needed re-applying before the gate. |
| RR-start | PASS | The signer, node, pod server, gate and proxy came up. The node's own DID equals the live node's, as expected: the restore brings the node key back, and that is why the project has no route out. `/readyz` first said `degraded` with the pod server, proxy and runner unreachable (2 seconds after the node and pod started), then `degraded` with only the runner unreachable once the proxy was up. The gate admitted a signed request from a member. Control: the same readiness check on the live node says `ready`. |
| RR-keys-disabled | PASS | `stratum installations` on the scratch node listed 13. All 3 undestroyed application keys were disabled with reason `restore`; destroyed keys were not. `stratum app resume` on a `pending_consent` installation was refused (exit 14, `conflict`). The same command on one armed `active` installation, signed by its owner through the scratch gate, exited 0; that key then listed no disabled key, and the other 2 still listed `restore`. The live row of that installation was unchanged. Controls: the listing check flags an enabled undestroyed key and a destroyed key claiming `restore`. |
| RR-member-pod | PASS | A different active member (not the armed owner) read a private pod file (208 bytes) through the scratch gate, signed. Its SHA-256 equalled the live copy read offline from the pods volume. An unsigned read of the same file got 401. Controls: an unsigned read of the public profile card got 200, and the hash of a different file does not match. |
| RR-jobs-idle (-pre, -end) | PASS | Job rows 16 before and after, lease rows 16 before and after, no `job.*` or `lease.*` audit record since the restore, no container on the node daemon except the scratch services, and the tenant daemon's container list unchanged. After the resume, the resumed installation's schedule cursor had moved forward, as the guide says; the other armed installation's had not. Controls: an altered copy and a foreign container are each recognised. |
| RR-federation-quiet | PASS | No `federation.*` audit record since the node started, and no log line mentioning federation. 6 federation peers were configured in the restored node, with federation egress disabled. Controls: the success pattern matches a known success line. The scratch node's log held 224 error lines; they were not analysed. |
| RS-after, RR-after, RR-after-audit | PASS | The live node project and runner had the same container ids, start times and restart counts as before. The 2 armed rows were unchanged. `/readyz` said `ready`. The live audit trail had no new record from the tail taken just before the scratch node started to the end of the run, so nothing the scratch run could cause (`installation.resumed`, `key.*`, `secret.*`, `member.*`, `config.*`, `federation.*`, and others) reached the live node. |
| RR-secrets-missing | INFO | **Not exercised.** See "What was not seen". |
| RR-not-run | INFO | The three parts left out on purpose. See "Deliberately not run". |
| RS4-window | INFO | 0 of the compared categories changed on live between the snapshot and the end. |
| RR-backup-left | INFO | The run's backup directory is in the live node's state volume. See above. |
| RS1-identity | INFO | The backup was encrypted to the node's existing recipients (2 configured); no configuration was changed. |
| RR-doc-start, RS-doc-env, RS-doc-project, RS-doc-chown | INFO | Four findings about the deployment guide. See "Findings from Part 2". |

### What was not seen

**A live installation's secret being marked `missing` with `secret.lost` after a restore was not seen on a host in this run.** The backup recorded 6 secret names, all `set`. Every one belongs to an installation that is over (withdrawn, key destroyed). The controller reconciles the secrets of live installations only, meaning state `pending_consent` or `active` (`crates/stratum-store/src/secret.rs`, `reconcile_secrets`), because a withdrawal destroys the key and the signer's record with it. So with a fresh `secrets` volume, the 6 rows stayed `set` after 60 seconds on the running node and no `secret.lost` was written. That is what the rule gives, and the run read it that way. A control (a row of an ended installation marked `missing`) was reported by the check.

The marking was seen once before, at alpha.18: on a scratch-project restore with a fresh `secrets` volume, a live installation's secret turned `missing` and one `secret.lost` was written ([SJ72](../step-4f/alpha18-host-run.md)). Nothing here repeats that at alpha.19.

### Deliberately not run

1. **The tenant side**: the runner, workspace slots and a job running on the restored node. No runner existed behind the scratch bridge directories. The live runner must not be pointed at a second node, so the restored node was degraded as designed and a job could only fail.
2. **Federation as the restored identity.** The restored node has the live node's DID. A second node answering for that DID in contact with peers would be two nodes with one identity, which is why the project had no route out. The run recorded no federation attempt (no audit record and no log line), and with federation egress disabled and no route out an attempt could not have reached a peer. It does not show federation working.
3. **Replacing the live node in place.** That stops the live node, which holds the two armed installations, and is the disaster-recovery drill itself.

### Findings from Part 2

| Finding | What happened to the guide |
|---|---|
| **Restore steps 4 and 5 did not start the proxy, and gave no resume command.** A restored node whose proxy is not started reports itself degraded. The command that re-enables a restored key, `stratum app resume <installation>`, is a member's command (signed by the installation's owner through the gate; an operator cannot run it for them) and appeared only in the scheduled-jobs guide. The Restore section also did not say what a started restored node does to recorded secrets. | **Fixed.** Step 5 now starts the gate and the proxy. The Restore section gains a paragraph on the resume and one on secrets, including the live-installations-only rule. |
| **Compose commands are written without `--env-file`, but `compose.yml` aborts while the two bridge variables are unset.** | **Already fixed**, in the guide on `main` before this record: the guide says every command needs `--env-file` and the restore-into-a-separate-project list says to use a scratch env file. No change. |
| **Step 1 would remove the live volumes by name.** | **Already fixed**, in the guide on `main` before this record: the step now says it is for the project you restore into, and to skip it for a separate project. No change. |
| **The `sudo chown` form, and an unpinned `alpine:3` in the rootless example.** | **Left as it is.** The guide already says the `sudo` and `nsenter` forms were not tried. Pinning an image tag needs a version chosen and tested on a host, which was not done. |

## What remains for a full-stack restore test

- Start a restored node on a host where the original is **stopped or gone**, so the identity is not doubled, and show it serving a member and federating. (Part 2 started one with no route out, and read its members and application keys, and, through its gate, one resume and one member's pod file.)
- Show the node marking a **live** installation's secret `missing` after a restore at alpha.19 (seen only at alpha.18, SJ72).
- Restore the tenant side: workspace slots (and their quarantine after a restore), the runner and the job images; show a scheduled job running again after the restore.
- Re-apply a suspension and a removal made after the backup, then start the gate.
- Restore in place on a live node's own volumes (SJ72 was a scratch-project restore at alpha.18, and Parts 1 and 2 were again scratch-project restores).
- Run it on a rootful host, and with the `sudo chown` and `nsenter` forms.
