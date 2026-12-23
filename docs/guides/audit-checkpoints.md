# Audit checkpoints: notice a shortened or rewritten audit log

A node's audit log is a hash chain: changing or removing a record inside it is always visible. Two things are not visible from the log alone. Someone with control of the node can cut records off the end, or write a whole new log. To notice either, a copy of where the log had got to must be kept somewhere that person does not control.

The node can write that copy for you: once a day (UTC), a small file holding the log's latest position, the checkpoint's number and the id of the checkpoint before it, signed by the node's key.

**Built 21 December 2026, not yet run on a host.** This is a first step. The node writes a file; it does not send anything to another node.

## Turn it on

1. Choose a directory on **another machine's** storage and mount it on the node's host. A directory on the node's own disk protects against nothing that matters here. Storage that lets the node add files but not change or delete them is best.
2. Give the `node` service that directory and its name, in a Compose override file:

   ```yaml
   services:
     node:
       environment:
         STRATUM_AUDIT_CHECKPOINT_DIR: /var/lib/stratum-checkpoints
       volumes:
         - type: bind
           source: /mnt/other-machine/stratum-checkpoints
           target: /var/lib/stratum-checkpoints
           bind:
             create_host_path: false
   ```

   The user the node runs as must be able to create files there. Without Compose, `stratumd serve --audit-checkpoint-dir <dir>` does the same. The path must be absolute.
3. Restart the node. Within moments the directory holds `audit-checkpoint-<YYYY-MM-DD>.json`, and the node's log says `audit checkpoint written`.

The setting is off unless you give it.

## Check a log against a checkpoint

```
stratumd audit verify --state-dir <state dir> --checkpoint-file audit-checkpoint-2026-12-21.json
```

The command checks that this node's key signed the file, that it was signed for the day in its name, that the log's chain is whole, and that the log still contains the signed position unchanged. It exits 0 and prints `extends signed checkpoint … of <day>` when all four hold. Otherwise it exits 1 and says which failed:

| Message | Meaning |
|---|---|
| `ends at … before checkpoint …` | Records were cut off the end. |
| `diverges from the checkpoint` | The log was rewritten at or before that position. |
| `not an audit checkpoint signed by this node` | The file is another node's, or the log now belongs to another node. |
| `not a signed event` | The file is empty or was changed. |
| `it was signed for … and its name is not that day's` | The file was renamed or copied over another. Do not rename the files. |

Check against the newest file for a cut, and an old one for a rewrite. Run it on a copy of the state directory held where you trust the `stratumd` binary: a person who controls the node also controls what a command on the node prints.

## Check all the files at once

```
stratumd audit verify --state-dir <state dir> --checkpoint-dir <directory of the files>
```

This holds the log to every file, and the files to each other. It prints how many there are and the first and last day, then:

- **`problem:`** Something is wrong, and the command exits 1. A file is not this node's checkpoint for its day; the log does not hold a position; or a checkpoint that a later one names is missing, so it was deleted. The node keeps its own copy of the last checkpoint it wrote, so a missing newest file is found too, if the state directory you check has that copy.
- **`fork:`** Two files have the same number, and the command exits 1. The node's history was carried on twice from one point: two nodes ran from one backup, or a node lost its state directory and could not see its older files when it wrote again. It is never caused by a clock.
- **`clock:`** A file bears an earlier day than the one written before it, because the node's clock was set back. The files are numbered in the order they were written, so nothing is wrong and the command still exits 0.
- **`gap:`** Nothing contradicts the node, and the command still exits 0. A day has no file; with no problem beside it, the next checkpoint follows the one before directly, so the node wrote none that day. Or the first file follows one that is not here, as it does once you delete old files. Delete only from the start, the lowest numbers first.

The position in the file is the same `<seq>:<hex>` that `--checkpoint` takes and `GET /api/v1/audit/checkpoint` answers.

## What to expect

- **One file a day, never replaced.** A restart on the same day writes nothing.
- **Missing days.** A day the node was off, or could not reach the directory or the signer, has no file. The node logs an error and tries again every ten minutes. It does not go `degraded`, so watch for the missing file from the other machine.
- **A file in the way.** If something else has the day's name, even an empty file, the node writes nothing over it and logs an error every ten minutes: `another file has the name of today's checkpoint`. Move it away and the node writes the day's checkpoint.
- **A directory that hangs.** The node stops within a few seconds all the same, and logs that the directory did not answer.
- **An unmounted directory.** If the mount is missing but its empty mount point exists, the node writes to the mount point. Check the files arrive on the other machine.
- **After a restore.** A restored log ends where the backup did, so it fails against checkpoints made after that backup. That is correct: records were lost. Keep the older files; the restored log must still pass against those. The backup does not hold the node's copy of its last checkpoint, so the restored node links its next one to the file it finds in the directory that was written last.

## What it does not do

- It does not show changes made since the last file, at most about a day's.
- It cannot show that the newest files were deleted when the node's own copy of the last one is gone too, or was changed by whoever deleted them.
- It does not stop someone who holds the node's key from signing a false checkpoint for a new day. They cannot change the files you already have.
- It does not raise an alarm. Someone must run the check. Sending checkpoints to a peer node that does is the next step and is not built.
