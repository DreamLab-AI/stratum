# Vault sync: an Obsidian folder in your own pod

`stratum vault` mirrors a folder that a note editor such as Obsidian edits into your own pod, and back. It is a command you run on your own computer with your own key file. Nothing about your key, your notes or your pod passes through anyone else: every request is signed by you, through the node's gate, to your pod only. The contract is [rows VS1 to VS39](../expectations/step-5.md#5b-vault-sync); the client reference is [stratum-node-cli](../crates/stratum-node-cli.md#step-5b-additions-vault-sync).

## What you get

- **A second copy of your vault, in your pod,** that a second computer can pull. Two computers can edit the same vault and sync through the pod.
- **Complete revisions only.** Each push ends by writing one small file, the manifest. Anyone reading your pod, and your other computers, see the last complete revision until a new manifest replaces it. A push that is cut off part way leaves the last revision as it was, and running it again finishes the job.
- **Nothing overwritten without a copy.** If you and another computer both changed a note, the pod's copy keeps the name and your version is saved beside it, named from its content. Both are kept, here and in the pod.
- **No sharing and no other member's access.** Another member's key cannot read or write your vault: the pod's own access control refuses it.

## What it is not

- **The pod copy cannot be browsed by note name.** The pod holds one file per distinct content, named by the SHA-256 of its bytes, and a manifest that maps your real note names to them. Without the manifest the pod shows a folder of 64-digit names. This is deliberate: it is what lets a push be cut off without breaking the last revision, and it means no note name, however odd, is ever refused by the pod.
- **Content names are visible to anyone you let list the container.** A blob's name is the SHA-256 of the file, so someone who can list `vault/<name>/blobs/` can confirm that a file they already have is in your vault. Your pod's access control keeps that list to you unless you change it.
- **Sharing one note is not designed.** There is no way to give another person read access to a single note: the notes are not separate resources you can name.
- **Not a backup of your history.** The pod holds the current revision and, briefly, bytes that a later push deletes. A deleted note leaves the pod at the next push.
- **Not the node's own backup.** The node's backups hold your pod as it is; see the operator's [Backup](../../deploy/README.md#list-and-delete-backups).

## Set up

1. Have your key file and your node's origin (the address your operator gave you). The commands below take them as `--key-file` and `--origin` (and `--connect` on the node's own host), as `stratum pod` does, or from `STRATUM_KEY_FILE`, `STRATUM_ORIGIN` and `STRATUM_CONNECT`.
2. Pick the folder. It must be a real folder, not a link to one. For Obsidian, that is the vault folder Obsidian opens.
3. First push, from the computer that has the notes:

   ```
   stratum --key-file ~/.stratum/me.nsec vault push ~/Notes --origin https://stratum.example
   ```

4. On the second computer, with an empty folder (or one with the same notes):

   ```
   stratum --key-file ~/.stratum/me.nsec vault pull ~/Notes --origin https://stratum.example
   ```

5. From then on, `vault sync` does a pull and then a push. Run it when you start and finish editing, or from a scheduler. `vault status` shows what a pull and a push would do and changes nothing. `vault repair <folder>` is for the rare case below.

`--name` chooses the vault (`a-z 0-9 -`, default `main`), so one pod can hold more than one. A folder remembers its vault, key and node in `<folder>/.stratum-vault/state.json`; that file is private to you, is never synced and is not for editing. Delete the `.stratum-vault` folder to start the folder afresh: the next sync treats every file as new on both sides, and a file that differs from the pod's becomes a conflict, so nothing is lost.

## What is synced and what is not

Synced: every regular file in the folder, in any depth, with any name Linux, macOS or Windows allows except those below. Not synced, and listed when seen:

- **Symbolic links**, to a file or a folder, inside or outside the folder. They are never followed. If you replace a synced folder with a link, or a folder cannot be read, everything under it is left exactly as the pod has it: nothing is removed from the pod and your other computers keep their copies. The folder is listed as skipped.
- **A file that disappears while the folder is being read**, or a subfolder you cannot read, is listed as skipped; the rest syncs.
- **Files over 50 MiB**, and files your node's limit refuses (its default is 16 MiB). The message names the file.
- **Names that are not valid UTF-8**, names with control characters or a backslash, and a name that differs from another only by upper or lower case (the later one is skipped).
- **At the top of the folder:** `.stratum-vault/`, `.trash/` and `.git/` never; `.obsidian/` (Obsidian's settings, plugins and themes) not unless you pass `--include-obsidian-config` the first time you sync the folder. Syncing editor settings between computers can break a plugin that holds a path or a token. Two computers may disagree about this: one that does not sync `.obsidian/` ignores those files when it pulls and leaves them in the pod untouched when it pushes, so it never deletes another computer's settings and neither refuses the other's revision.

Empty folders are not synced; a folder exists in a revision only because a file is in it.

When anything is skipped, or a conflict is kept, the command finishes the rest, prints what needs your attention and exits with status 69. That includes a push where no file could be sent: it says nothing was published and names the revision that is still current.

A note a pull could not write (for example because a link sits at its name) is held: `vault status` lists it with the reason, and a push leaves it alone. Once the pod's copy of the note is back to what you last synced, the hold ends by itself and your edit is pushed.

Only one command that changes things runs on a folder at a time. A second `push`, `pull`, `sync` or `repair` on the same folder exits with status 70 ("another vault command is running") and changes nothing, so a script can wait and run it again; `vault status` never waits and never changes anything. The lock is an advisory lock on `.stratum-vault/lock` (it goes when the command ends, even if the command crashes); it does not work across a network filesystem, so keep a vault folder on a local disk.

## Conflicts

If you changed a note and the pod's copy of it changed too, `pull` keeps both:

- the note keeps the pod's version under its name, and
- your version is saved beside it as `<name>.conflict-<8 hex digits>.<extension>` (`Plan.md` becomes `Plan.conflict-3fa9c12e.md`).

Both reach the pod on the next push and the other computer on its next pull. Open the two, merge them by hand into the note, and delete the conflict file. The name depends only on the note's name and your version's bytes, so pulling twice does not make a second copy, and a different file already at that name is never replaced (the note is reported as not applied, and left as it is).

If you deleted a note on one computer and edited it on another, the edit wins and the command says so. A note deleted on one computer and untouched on another is deleted on the other at its next pull.

## Renames and deletes

A rename is a delete and a create that moves no data: the new revision names the same bytes under the new path. A note you delete locally is removed from the next revision only if the pod's copy is the one you last synced, and its bytes are then deleted from the pod after the new manifest is written. If you used two computers and one is behind, `push` refuses and tells you to pull first (exit 31); nothing is written.

## Limits

- **A manifest may have at most 8 MiB**, about 38,000 notes with typical paths. A vault that would exceed it is refused before anything is sent.
- **Pace.** The client sends at most about 8 requests a second, under the gate's default of 10 for one member, so a first push of 2,000 notes takes about four minutes. A push you stop can be started again.
- **Names are compared as they are.** Unicode normalisation is not handled: the same name typed as precomposed and as combining characters is two files. A computer that normalises names can then see a clash the pod does not have. Case is folded for ASCII only.
- **After the node is restored from a backup.** If the pod went back to an older revision than a computer last synced, that computer refuses to sync (it would otherwise trust a pod that is behind it). Move its `.stratum-vault` folder away and run `vault sync`: the folder is then synced afresh, files that differ from the pod's come back as conflicts that keep both versions, and nothing is lost.
- **One writer at a time per revision.** Two computers pushing at the same moment are ordered by the pod: the second is refused and pulls.
- **A rare repair.** If the pod's own cleanup and a second computer's push cross, a revision can name a bytes file that is gone. `pull` then reports the revision as incomplete and applies nothing; run `stratum vault repair <folder>` on a computer that holds the notes: it writes the missing bytes back from that folder's own files, and reports any it cannot.

## Safety, in short

- Every write to the pod is conditional (create-only, or on the entity tag you last read), so a stale computer cannot overwrite a newer revision. A write that is cut off or answered with an error is never simply sent again: the client reads the manifest back to see whether it landed. If the read-back cannot be done either, nothing is deleted until a later run has read the manifest and checked what it still names.
- Before it deletes each old blob the client checks that the manifest has not changed (a cheap `HEAD`, and a full read only if it has), after it has looked at the blob itself, and keeps any blob a newer manifest names. A window remains between the last look and the delete itself: the client's pacing (about a tenth of a second), the delete's own round trip (no hard bound; the client does not retry the delete, so a busy gate makes it look again first), and, if the manifest had just changed, the time to read it again (up to 8 MiB). In that window another computer could name a blob that is being deleted; the result is an incomplete revision that `pull` reports and `vault repair` fixes.
- A manifest read from the pod is checked before anything is written: it cannot name a path outside the folder, a link, or a file under `.stratum-vault/`.
- Nothing is hand-rolled cryptography: SHA-256 from the workspace's `sha2` crate names and checks the bytes, and every request is signed by the existing NIP-98 path of the other member commands.

## If the pod's manifest is refused

A manifest in the pod that this client refuses (a hand edit, another tool, a damaged copy) stops every command on every device, `repair` included, with the reason; this client never writes such a manifest, and cannot replace one. To recover, look at the reason it gives and fix the one resource `/pods/<your key>/vault/<name>/manifest.json` with `stratum pod get` and `stratum pod put` (keep `format`, `vault` and `revision`, and make each file entry's `pod` equal its `sha256`, with no duplicate or case-only duplicate path), or delete it with `stratum pod rm` and then, on the device that holds the most recent copy, move its `.stratum-vault` folder away and push again: the other devices then pull the new vault and keep both versions of every difference.
