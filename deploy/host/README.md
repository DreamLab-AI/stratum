# Step 3b host preparation

`stratum-host.sh` prepares the target host for Step 3b, as the contract's
[Host preparation](../../docs/expectations/step-3b.md#host-preparation) section
sets out. It is a bash script that runs as root on the host itself, never in a
container. The repository holds no host-specific values. Every user, path and
file is an argument, or the environment variable named beside it.

It checks each item first and creates only what is missing. A second run
changes nothing and says so. It writes no cgroup delegation drop-in, never
deletes anything that existed before it ran, and never talks to the host's
rootful Docker daemon.

## Commands

| Command | Root | Items | What it does |
|---|---|---|---|
| `check` | yes (it warns and mostly fails without root) | 1–8 | Read-only. Prints one `PASS`/`FAIL` line per item and the facts E3b.36 records: systemd version, cgroup version, delegated controllers, the tenant daemon's `docker info`, unit and lingering state, both users' subordinate ranges and whether they overlap, and the bridge ACLs. Exits 1 if any item fails. Item 7 is skipped when neither `--slot-dir` nor `--workspace-root` is given; item 8 is listed, not checked |
| `prepare` | required | 1–6, 8 | Checks each item in order and creates what is missing. It stops at the first item that fails, with the reason, and goes no further |
| `add-slots` | required | 7 | Makes the project's workspace slots up to `--slots` in total, at `--usable-size` usable bytes each. Existing slots are checked, never changed or removed |
| `undo` | required | reverse | Reverses what `prepare` and `add-slots` recorded in the state file, newest first. It deletes nothing the script did not create |

Each `prepare` line reads `checked`, `created`, `already present`, `would …`
(in a dry run) or `FAILED: <reason>`.

`--dry-run` works with `prepare`, `add-slots` and `undo`. It prints each
command it would run and changes nothing. In a dry run, an item that depends on
one still to be created is reported as not evaluated.

## Arguments

| Option | Environment | Used by | Meaning |
|---|---|---|---|
| `--tenant-user NAME` | `STRATUM_TENANT_USER` | all | The tenant daemon user |
| `--tenant-home PATH` | `STRATUM_TENANT_HOME` | prepare | Home directory for the tenant user. Used only when the user does not exist yet; it must not exist either |
| `--tenant-shell PATH` | `STRATUM_TENANT_SHELL` | prepare | Login shell when creating the user (default `/bin/bash`) |
| `--node-user NAME` | `STRATUM_NODE_USER` | check, prepare | The node daemon user. Read, never changed |
| `--bridge-parent PATH` | `STRATUM_BRIDGE_PARENT` | check, prepare, undo | A root-owned, mode 0755 directory outside both users' homes |
| `--project NAME` | `STRATUM_PROJECT` | all | The Compose project name: lower-case letters, digits, `-`, `_` |
| `--state-dir PATH` | `STRATUM_STATE_DIR` | prepare, add-slots, undo | Root-owned directory, not writable by group or others, holding `stratum-host.state` |
| `--rootless-extras FILE` | `STRATUM_ROOTLESS_EXTRAS` | check, prepare | Docker's `docker-rootless-extras-<version>.tgz`. `<version>` must equal `dockerd --version` |
| `--rootless-extras-sha256 HEX` | `STRATUM_ROOTLESS_EXTRAS_SHA256` | check, prepare | Its SHA-256 |
| `--slirp4netns FILE` | `STRATUM_SLIRP4NETNS` | check, prepare | The static slirp4netns binary |
| `--slirp4netns-sha256 HEX` | `STRATUM_SLIRP4NETNS_SHA256` | check, prepare | Its SHA-256 |
| `--image FILE` (repeatable) | `STRATUM_IMAGES` (colon-separated) | prepare | Image archives (`docker save` output) to load into the tenant daemon |
| `--rootful-socket PATH` | `STRATUM_ROOTFUL_SOCKET` | check, prepare | The rootful Docker socket the tenant user must not be able to write (default `/var/run/docker.sock`) |
| `--slot-dir PATH` | `STRATUM_SLOT_DIR` | check, add-slots, undo | Directory for the slot image files (created root-owned, 0700, copy-on-write off) |
| `--workspace-root PATH` | `STRATUM_WORKSPACE_ROOT` | check, add-slots, undo | Directory for the slot mount points and `markers/` (root-owned, 0755) |
| `--slots N` | `STRATUM_SLOTS` | check, add-slots | Total number of slots the project should have, 1 to 256 |
| `--usable-size SIZE` | `STRATUM_USABLE_SIZE` | check, add-slots | Usable bytes per empty slot (`limits.workspace_bytes_per_tenant`), for example `10GiB` or `1024MiB`. Suffixes are binary |
| `--dry-run` | — | prepare, add-slots, undo | Print, change nothing |
| `--host` | — | undo | Also reverse the host-wide items: 8, the bridge parent, 5, 4, 3 and 2 |
| `--delete-slots-with-tenant-data` | — | undo | Also delete slots that hold data or a marker. **Not reversible** |

The directories the script creates or compares (`--tenant-home`,
`--bridge-parent`, `--state-dir`, `--slot-dir`, `--workspace-root`) must be
absolute and canonical: no symlinks, no `..` and no trailing `/`. Their parent
must already exist. The script creates only the last component.

## Paths the script derives

The Compose files and the runner's configuration must use these paths:

| What | Path | Owner, mode |
|---|---|---|
| Project bridge directory | `<bridge-parent>/<project>` | root, 0755 |
| Lease bridge | `<bridge-parent>/<project>/lease` | node-mapped 65532, `drwx--x---+` |
| Runner bridge | `<bridge-parent>/<project>/runner` | tenant daemon user, `drwx--x---+` |
| Slot image | `<slot-dir>/slot<N>.img` | root, 0600, preallocated |
| Slot mount point | `<workspace-root>/slot<N>` | filesystem root: tenant-mapped 65532, 0700 |
| Markers | `<workspace-root>/markers` | tenant daemon user, 0700 |
| Runner scratch | `<workspace-root>/markers/reports/` and `<workspace-root>/markers/.tmp-*` | made by the runner, not by the script: a report file per wipe or check, and unfinished marker writes |
| Mount unit | `/etc/systemd/system/<systemd-escape of the mount point>.mount` | first line `# Managed by stratum-host.sh: project=<project> slot=slot<N>` |

Slots are numbered from 0. Mapped 65532 is the subordinate range start plus
65531, worked out from `/etc/subuid` and `/etc/subgid`. The GID comes from the
subgid range.

The bridge ACLs are those in the contract's "Processes and networks", in the
form the host spike measured:

```
lease:   access  u:<tenant uid>:x, u:<tenant-mapped 65532>:x
         default u::rwx, g::---, o::---, u:<tenant-mapped 65532>:rwx, m::rwx
runner:  access  u:<node-mapped 65532>:x
         default u::rwx, g::---, o::---, u:<node-mapped 65532>:rw, m::rwx
```

`check` compares the full ACL, the numeric owner and mode 0710. If an existing
directory differs, `prepare` stops and leaves it alone.

## What each item does

| # | Item | `prepare` / `add-slots` creates | `undo` |
|---|---|---|---|
| 1 | cgroups | Nothing. Checks cgroup v2 unified first, then after item 4 that the tenant user's manager lists `cpu`, `memory`, `pids`. If a controller is missing it stops (open question X1b) | — |
| 2 | Tenant daemon user | `useradd -r -U -m`, password locked. An existing user is checked (system UID, locked password, no SSH key, cannot write the rootful socket, not in its group, shares nothing with the node user) and never changed | Reversible (with `--host`): `userdel -r`, only after items 4 and 5 are undone |
| 3 | Subordinate ranges | One UID and one GID range of 65536 above every existing entry. Existing ranges are checked for overlap, never changed. Stops if NSS supplies subordinate ranges from somewhere other than files | Reversible with care (with `--host`): files left under the old numeric owners stay until deleted, and the range must not be reissued to another user while they exist |
| 4 | Lingering | `loginctl enable-linger`, then waits for `user@<uid>.service`. If lingering is on but the manager is down, it re-applies lingering and does not record it | Reversible (with `--host`): `disable-linger` |
| 5 | Tenant daemon | Verifies both checksums and that the extras match the engine version. `dockerd-rootless-setuptool.sh`, `dockerd-rootless.sh`, `rootlesskit` and `slirp4netns` must be in `<home>/bin` and match. Any other archive member must match if present; if absent it is listed, not failed. Installs the extras and slirp4netns into `<home>/bin`, links `<home>/bin/docker` to the host CLI, and runs `dockerd-rootless-setuptool.sh install` as the user. Then checks the unit is enabled, the data root is owned by the user, cgroup v2 with the systemd driver, `live-restore` off, and `seccomp` and `rootless` in the security options. It never overwrites an existing file that differs, and it never edits `daemon.json`: a complete install that fails a check is reported, not changed | Reversible (with `--host`): refuses while the tenant daemon has containers; otherwise the setup tool's `uninstall`, removal of the data root (which deletes the loaded images) and of the files it installed |
| 5 | Tenant cgroup slice | The runner bind-mounts the tenant manager's `user.slice` cgroup, which systemd only creates when a unit first lands in it, so on a fresh host and after every reboot the bind source is missing and the runner cannot start. Writes `<home>/.config/systemd/user/docker.service.d/stratum-slice.conf` (`Wants=user.slice`, `After=user.slice`) as the tenant user, reloads the manager and starts `user.slice` now. Then checks the slice directory exists and offers `cpu`, `memory` and `pids`. An existing drop-in that differs is refused, never rewritten. It runs on a host whose daemon was installed earlier too, so re-running `prepare` repairs an older preparation | Reversible (with `--host`, ahead of the daemon's own undo): removes the drop-in and its directory if empty. A running `user.slice` is left; it goes with the manager |
| 6 | Bridge directories | The bridge parent (if missing), `<project>/`, `lease/`, `runner/` with owners and ACLs | Reversible: `rmdir` of the project's directories, which must be empty. The parent is removed only with `--host` |
| 7 | Workspace slots | See below | Reversible while the slot is empty: stop and disable the unit, remove it, delete the image and the mount point. With `--host`, the `user@<uid>.service.wants` directory is removed if enabling created it and it is empty |
| 8 | Application images | `docker load` as the tenant user, fed on stdin. Image IDs that were not present before are recorded | Reversible (with `--host`): `docker image rm` of the recorded IDs |

### Slot creation (item 7)

For each missing slot, `add-slots`:

1. creates the slot directory if missing, with `chattr +C` on btrfs. On ext4
   and xfs a preallocated file has no copy-on-write. Any other filesystem stops
   the run. An existing slot directory on btrfs without the `C` attribute also
   stops it;
2. `fallocate`s the image (not sparse) at the usable size and runs `mkfs.ext4 -m 0 -E nodiscard,lazy_itable_init=0,lazy_journal_init=0` (disabling discard and lazy init so neither `mke2fs` nor `ext4lazyinit` punches holes into the preallocated file over a loop device);
3. loop-mounts it with `nodev,nosuid,noexec` and measures the usable size as
   `f_bavail × f_frsize`;
4. if the usable size is short, unmounts, enlarges the file by the shortfall
   plus 1 % of the requested usable size, and formats again. It makes at most
   three attempts in total. If the slot is still short, it removes the image
   and stops (E3b.36a);
5. sets the filesystem root to tenant-mapped 65532, mode 0700, and unmounts;
6. writes the mount unit (`Before=` and `WantedBy=` `user@<uid>.service`, plus
   `WantedBy=multi-user.target`) and runs `systemctl enable --now`;
7. checks the result and prints the file size, the usable size and the
   overhead, in bytes and as a percentage of the file size.

Tell members the usable size, never the file size.

### After `add-slots`: tell the runner and the node

The script makes the slots; it does not configure Stratum. `add-slots` ends by
printing what to set, and `check` with the slot arguments prints each slot's
sizes again:

- In the **tenant project's env file**: `STRATUM_WORKSPACE_ROOT`, the same
  path as `--workspace-root`, and `STRATUM_SLOTS`, the slot names separated by
  commas (`slot0,slot1,slot2`). That `STRATUM_SLOTS` is a list of names read by
  `deploy/tenant-compose.workspace.yml`. The `STRATUM_SLOTS` this script reads
  is a count. Keep the two in their own env files.
- **Restart the tenant project with the workspace override**, as the tenant
  daemon user. The runner reads its slots only at start:

  ```sh
  docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.workspace.yml \
      --env-file <tenant env file> up -d
  ```

- On the **node**, `limits.workspace_bytes_per_tenant` must equal
  `--usable-size`, in bytes. Nothing in the script checks this. The runner
  measures each empty slot when it is first given to a member, and refuses one
  that shows less than the node's value, so a mismatch shows as members whose
  installations get no workspace.

[`deploy/README.md`](../README.md#workspace-slots-3b-3) has the rest: listing
slots, quarantine, and wiping.

### Slots holding data

`undo` treats a slot as holding tenant data if any of these is true:

- anything other than an empty `lost+found` is in its root;
- a marker `<workspace-root>/markers/slot<N>` exists;
- it is not mounted, so it cannot be checked.

Such a slot is left in place, and the run reports it and exits 1. Only
`--delete-slots-with-tenant-data` deletes it, together with its marker.
Deleting it is not reversible.

Wipe a slot with `stratum member wipe-workspace` before `undo`, with the
runner still up: the wipe empties it and removes its marker, and `undo` then
treats it as empty.

### The runner's scratch in `markers/`

The runner keeps two kinds of file in `markers/` beside the markers: one
report file per slot in `markers/reports/`, written by its wipe and check
containers, and `.tmp-*` files, which are marker writes that were interrupted.
Neither holds tenant data. Once every slot of the project is gone, `undo`
deletes them and removes `markers/reports/` before it removes `markers/`.

It does this only when nothing else is in `markers/`. While a marker remains,
or any file the runner would not have made, `undo` deletes nothing there,
reports `markers/` as not empty and exits 1.

## The state file

`<state-dir>/stratum-host.state` lists, one per line, what the script created.
It is rewritten atomically after each creation, so a run that stops part-way
can still be undone.

Before `undo` deletes anything, it re-derives each recorded path from the
arguments given and refuses a record that does not match. So pass `undo` the
same `--bridge-parent`, `--slot-dir`, `--workspace-root`, `--tenant-user` and
`--project` that created it.

Items that already existed before `prepare` are never recorded, so `undo` never
removes them. On the target host the tenant daemon user, its ranges, lingering
and its rootless daemon already exist from the host spike, and they stay.

`undo --project P` reverses only that project's slots and bridge directories.
This is how a trial project is removed beside the operator's (E3b.37).
`undo --host` reverses the host-wide items, and only once no project's records
remain.

## Order

1. `check`: record the output, with placeholders substituted, as E3b.36's
   evidence. It changes nothing.
2. `prepare --dry-run`, then `prepare` (3b-2: items 1–6 and 8).
3. `check` again: every item from 1 to 6 should pass.
4. Start the tenant project.
5. For 3b-3: `add-slots --dry-run`, then `add-slots`. Record its output as
   E3b.36a's evidence. Then run `check` with the slot arguments, set the two
   tenant variables and the node's `limits.workspace_bytes_per_tenant`, and
   restart the tenant project with the workspace override (see "After
   `add-slots`").
6. To remove a trial project: wipe its slots, stop its Compose projects, then
   `undo --project <trial>`. A runner that stops cleanly removes its own
   `runner.sock` (from `0.1.0-alpha.6`); one that was killed leaves it, and
   `undo` then refuses the `runner/` directory as not empty. With the tenant
   project down, remove that one socket by hand and run `undo` again.

`prepare` checks item 5's checksums on every run, so it needs
`--rootless-extras`, `--slirp4netns` and their SHA-256 even when the daemon is
already installed. Without them, item 5 fails as "not verified".

## Operations note

`loginctl terminate-user <tenant-user>` stops the tenant user's manager and
its daemon. They stay down, although lingering is still recorded, until one of
these happens:

- `loginctl enable-linger <tenant-user>` is run again;
- the user manager is started (`systemctl start user@<tenant-uid>.service`);
- the host reboots.

`prepare` reports this state under item 4 and re-applies lingering. A daemon
restart kills every job container (no restart policy, `live-restore` off). The
runner comes back by its own `unless-stopped` policy.

## Worked example

Placeholders only; substitute the host's values.

```sh
export STRATUM_TENANT_USER=<tenant-user>
export STRATUM_NODE_USER=<node-user>
export STRATUM_BRIDGE_PARENT=<bridge-parent>         # root-owned 0755, outside both homes
export STRATUM_PROJECT=<project>
export STRATUM_STATE_DIR=<state-dir>                 # root-owned 0700
export STRATUM_ROOTLESS_EXTRAS=<downloads>/docker-rootless-extras-<engine-version>.tgz
export STRATUM_ROOTLESS_EXTRAS_SHA256=<sha256>
export STRATUM_SLIRP4NETNS=<downloads>/slirp4netns
export STRATUM_SLIRP4NETNS_SHA256=<sha256>

sudo -E deploy/host/stratum-host.sh check
sudo -E deploy/host/stratum-host.sh prepare --dry-run --image <archives>/runner.tar
sudo -E deploy/host/stratum-host.sh prepare --image <archives>/runner.tar
sudo -E deploy/host/stratum-host.sh check            # items 1-6 pass

# 3b-3: three slots of 1 GiB usable for a trial project
sudo -E deploy/host/stratum-host.sh add-slots --dry-run \
    --slot-dir <slot-dir> --workspace-root <workspace-root> --slots 3 --usable-size 1GiB
sudo -E deploy/host/stratum-host.sh add-slots \
    --slot-dir <slot-dir> --workspace-root <workspace-root> --slots 3 --usable-size 1GiB
sudo -E deploy/host/stratum-host.sh check \
    --slot-dir <slot-dir> --workspace-root <workspace-root> --slots 3 --usable-size 1GiB

# remove the trial project's slots (empty ones only) and bridges
sudo -E deploy/host/stratum-host.sh undo --dry-run \
    --slot-dir <slot-dir> --workspace-root <workspace-root>
sudo -E deploy/host/stratum-host.sh undo \
    --slot-dir <slot-dir> --workspace-root <workspace-root>
```

`sudo -E` keeps the `STRATUM_*` variables. The options work just as well
without them.

## Not verified from the repository

The script was written and linted in a container, not on the target host.
These points need checking on the host the first time it runs:

- the mount unit's ordering against `user@<uid>.service` across a reboot
  (`systemctl list-dependencies user@<uid>.service`, then reboot and confirm
  that each slot was mounted before the tenant daemon started);
- that `dockerd-rootless-setuptool.sh install` completes non-interactively with
  the environment the script passes (`XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`);
- the slot-sizing readings: "shortfall plus 1 %" is taken as 1 % of the
  requested usable size, and "at most three times" as three formats in total;
- `lost+found` in each slot, owned by root, which the runner's emptiness check
  and its wipe (as 65532) must ignore;
- that the rootless tenant daemon accepts `propagation: rslave` on the
  workspace root's bind (`deploy/tenant-compose.workspace.yml`). If it refuses,
  the runner does not start with the override; the fallback is to drop that
  line and restart the runner after any slot is mounted or remounted;
- `undo`'s clearing of the runner's scratch in `markers/`, which was exercised
  on a temporary directory only;
- that the extras match the engine: this is checked by archive name only.
