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
treats it as empty (on a stopped or trial project only: see the warning below).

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

**Warning: do not run `undo` on a node in service.** It is not a way to remove
one slot from a running project. After `add-slots`, `undo --project P` reverses
**every** item the state file records for that project and removes each one that
is empty, including the live lease bridge directory, which is empty between
jobs. The proxy keeps the old inode until restarted, job leases fail until the
directory is made again, and `undo` ends with exit 1 ("some items were left in
place"), which reads as a partial failure. Read the whole `--dry-run` output
first, not a `tail` of it ([finding](../../docs/evidence/step-4f/alpha20-host-run.md#alpha20-findings)).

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

## Several nodes on one host: `stratum-instance`

`stratum-instance`, beside this script, runs one node's two Compose projects
and its host preparation from that node's **instance file**,
`/etc/stratum/instances/<instance>.env`. That way, two nodes on one host cannot
be started with each other's ports, projects, directories or users. Like
`stratum-host.sh` it is bash, and it holds no host-specific value. The
instance directory can be moved with `STRATUM_INSTANCE_DIR`, which the tests
use.

Start the file from
[`deploy/examples/instance.env.example`](../examples/instance.env.example),
which explains each variable. The file is root-owned, mode 0644, and **holds
no secret**: only names, ports and paths. It is read twice, once by the
wrapper and once by `docker compose --env-file`, so its format is strict. Each
line is `KEY=VALUE`, and a value may not contain quotes, spaces, `$` or `#`.

| Command | Runs |
|---|---|
| `stratum-instance check` | Reads every `*.env` in the directory (no other file) and refuses, with exit 1, anything listed below. Read-only; needs no root |
| `stratum-instance <instance> node <compose args>` | `check`, then, as `STRATUM_NODE_USER`: `docker compose -p $STRATUM_PROJECT -f $STRATUM_RELEASE_DIR/deploy/compose.yml [-f each of STRATUM_NODE_OVERRIDES] --env-file <instance file> <compose args>` |
| `stratum-instance <instance> tenant <compose args>` | The same for the tenant project, as `STRATUM_TENANT_USER`, with `-p $STRATUM_TENANT_PROJECT`, `$STRATUM_TENANT_RELEASE_DIR/deploy/tenant-compose.yml` (default `STRATUM_RELEASE_DIR`) and `STRATUM_TENANT_OVERRIDES` |
| `stratum-instance <instance> host <check\|prepare\|add-slots\|undo> [options]` | `check`, then, as root, `$STRATUM_RELEASE_DIR/deploy/host/stratum-host.sh` with the options in the table below |

`check` refuses:

- a file that is malformed, or not owned by root (or, for a read-only `check`,
  by the user running it), or writable by group or others;
- a file whose `STRATUM_INSTANCE` is not its file name;
- a missing required key, a key set twice, and an unknown key. A key is known
  if the wrapper reads it, or if one of the release's `deploy/*.yml` files or
  one of the instance's own override files does. This catches a misspelt
  port, which Compose would otherwise replace with its default;
- a key whose name looks like a secret (`PASSWORD`, `SECRET`, `TOKEN`, `NSEC`,
  `PRIVATE`);
- a port that is not a number from 1024 to 65535;
- bridges that are not `<STRATUM_BRIDGE_PARENT>/<host project>/runner` and
  `…/lease`, where this script makes them. The host project is
  `STRATUM_HOST_PROJECT`, or `STRATUM_PROJECT` if that is unset;
- slot settings given only in part;
- across any two files, naming both files and the value:
  - one port used twice, in any combination of node and gate ports;
  - one Compose project name used twice, node or tenant;
  - one host project (this script's `--project`) used twice;
  - the same public origin;
  - a runner or lease bridge, state directory, slot directory or workspace
    root that is equal to, or lies inside, one of the other file's. The
    workspace root is bind-mounted recursively, so one inside another would
    carry the other node's slot mounts into its runner;
  - the same tenant user, unless both files set
    `STRATUM_SHARE_TENANT_DAEMON=yes`;
  - one file's tenant user as the other file's node user.

The bridge parent may be shared. So may the node daemon user: every node on
the host normally uses the same one.

An override that binds a host file needs the file's path in the instance
file. For LAN federation, for instance, add `compose.federation.yml` to
`STRATUM_NODE_OVERRIDES` and set `STRATUM_FEDERATION_CA_FILE` to the CA
certificate's path. Keep such a bind source out of `/etc` and `/run`. A
rootless Docker daemon runs in a mount namespace of its own, with a private
copy of `/etc` made when it started, so it may not see a file put under `/etc`
afterwards, and `up` fails with `bind source path does not exist` (seen on a
host when the federation override was added to a second instance). Put the
file where the node daemon user's daemon reads the host's own tree, such as
`/var/lib/stratum-federation/ca.pem`, root-owned and mode 0644.

How the wrapper runs Compose:

- Compose runs as the daemon user through `runuser` (directly, if the caller
  is already that user), in its release's `deploy/` directory.
- Compose replaces the wrapper (`exec`), so its exit status is the wrapper's,
  unchanged: `node exec -T node stratum status` exits 3 on an unclaimed node,
  as `stratum status` does. `host` replaces itself with this script the same
  way. The wrapper's own message, `unexpected failure at line …`, means a
  fault in the wrapper, never a failing Compose or host command.
- The environment is empty apart from `HOME`, `USER`, `PATH`,
  `XDG_RUNTIME_DIR` and `DOCKER_HOST`. That user's rootless socket, or
  `STRATUM_NODE_DOCKER_SOCKET` or `STRATUM_TENANT_DOCKER_SOCKET` if set, goes
  in `DOCKER_HOST`. The caller's environment is dropped because Compose
  prefers it to `--env-file`: a `STRATUM_GATE_PORT` exported in root's shell
  would otherwise win over the instance file.
- Before `up`, `create`, `start`, `restart` or `run`, the wrapper resolves the
  configuration with `docker compose … config`. It starts nothing if any
  service publishes a port on an address other than `127.0.0.1`, or uses
  `network_mode: host`, whatever an override file says.
- So that this check cannot be skipped or pointed at other files, the wrapper
  refuses (exit 2, nothing run):
  - any option before the subcommand (`node --profile x up -d`, which would
    hide `up` from the check);
  - `--file`, `--project-name`, `--env-file`, `--profile` and
    `--project-directory` anywhere, since Compose also reads them after the
    subcommand;
  - `-p` anywhere but `run`, and `-f` anywhere but `logs` (follow) and `rm`
    (force), alone or in a cluster such as `-dp`;
  - for `run`, a `-p`/`--publish` not of the form `127.0.0.1:…`;
  - for `exec` and `run`, an option the wrapper does not know, because it must
    find the service name. The words after the service name are the
    container's command and are not read.

Options passed to `stratum-host.sh` by `host`:

| Option | From | Commands |
|---|---|---|
| `--tenant-user`, `--node-user`, `--bridge-parent`, `--project`, `--state-dir` | `STRATUM_TENANT_USER`, `STRATUM_NODE_USER`, `STRATUM_BRIDGE_PARENT`, `STRATUM_HOST_PROJECT` (default `STRATUM_PROJECT`), `STRATUM_STATE_DIR` | all |
| `--tenant-home` | `STRATUM_TENANT_HOME`, if set | prepare |
| `--slot-dir`, `--workspace-root` | `STRATUM_SLOT_DIR`, `STRATUM_WORKSPACE_ROOT`, if set | all |
| `--slots`, `--usable-size` | `STRATUM_SLOT_COUNT` (the count, never the list of names in `STRATUM_SLOTS`), `STRATUM_USABLE_SIZE` | check, add-slots |

The caller may not pass these options. The wrapper refuses them, because the
instance file sets them. It also removes the matching `STRATUM_*` variables
from the script's environment, so a value left exported in the shell cannot
stand in for the instance's. A list of slot names in `STRATUM_SLOTS` would
otherwise stop the script.

The host-wide inputs are passed through, as options or environment variables,
exactly as for this script alone: `--rootless-extras`, `--slirp4netns` and
their SHA-256, `--image`, `--rootful-socket`, `--tenant-shell`, `--dry-run`,
`--host` and `--delete-slots-with-tenant-data`.

> **Warning: undo an instance only through the wrapper.** In this release,
> the image records in the state file (`image host <id>`) name no tenant user.
> `stratum-host.sh undo --host` removes those image IDs from the daemon of
> whatever `--tenant-user` it is given. Image IDs are content hashes, so both
> tenant daemons hold the same ones. Run by hand with one node's
> `--state-dir` and the other node's `--tenant-user`, it deletes the other
> node's unused job and workspace images. `stratum-instance <instance> host
> undo` always takes both from the same instance file and refuses them on its
> command line. Never call `stratum-host.sh undo` directly on a host with
> more than one instance file.

`host undo --host` is refused while another instance file names the same
tenant user. With a shared tenant daemon, the images and daemon items that one
instance's state file records are also in use by the other node.

### Adopting a node that predates the wrapper

A node set up by hand before this wrapper may not fit the instance file's
defaults. A real first node was found with:

- this script run with `--project stratum`, so its bridges are under
  `<bridge parent>/stratum/`;
- its node Compose project named `stratum-unified` and its tenant project
  `stratum-tenant`;
- the node and tenant projects run from different release directories.

Describe it as it is, so that `check` compares the new node with what is
really on the host:

```sh
# Comments go on their own lines: a value may not hold spaces or '#'.
STRATUM_INSTANCE=unified
# The node project's -p, as `docker compose ls` shows it.
STRATUM_PROJECT=stratum-unified
# This script's --project: the name in the bridge paths.
STRATUM_HOST_PROJECT=stratum
STRATUM_TENANT_PROJECT=stratum-tenant
# The node project's files, and this script.
STRATUM_RELEASE_DIR=/opt/stratum-releases/v0.1.0-alpha.20
# The tenant project's files.
STRATUM_TENANT_RELEASE_DIR=/opt/stratum-releases/v0.1.0-alpha.12
# Under STRATUM_HOST_PROJECT.
STRATUM_RUNNER_BRIDGE=/var/lib/stratum-bridges/stratum/runner
STRATUM_LEASE_BRIDGE=/var/lib/stratum-bridges/stratum/lease
# The --state-dir it was prepared with.
STRATUM_STATE_DIR=/var/lib/stratum-host-state/unified
# ... and the rest, as in deploy/examples/instance.env.example.
```

Read each value from the host, not from memory:

- `docker compose ls`, as each daemon user, gives the project names and the
  Compose files they were started from;
- `findmnt` and the bridge directories give the bridge, slot and workspace
  paths;
- the state file gives the state directory.

Writing this file changes nothing on the node, and `check` only reads it.
Keep the node on its old commands until `stratum-instance unified node config`
and `… tenant config` print the same resolved configuration as the commands
it was started with (diff the two outputs). After that, the wrapper can run
it. `host` passes `--project stratum`, so `add-slots` and `undo` find the
node's own records.

### Runbook notes for the node image

The node image has no shell tools: no `sh` and no `cat`. So
`node exec -T node cat …` fails. Copy files out of the container with
`docker compose cp`, which needs no tool inside it:

```sh
# As root: cp to stdout gives a tar stream; tar extracts the one file.
stratum-instance forum node cp node:/var/lib/stratum/state/bootstrap-token - | tar -xO >./bootstrap-token
```

The destination of a plain `node cp node:… <path>` is written by the node
daemon user, not by the caller, and a relative path is relative to the
release's `deploy/` directory, where the wrapper runs Compose. Name an
absolute path in a directory that user can write, such as its home, then move
the file:

```sh
node_home=$(getent passwd stratum-node | cut -d: -f6)
stratum-instance forum node cp node:/var/lib/stratum/state/bootstrap-token "$node_home/bootstrap-token"
```

The token is a secret until it is used: keep it mode 0600, and delete it once
`setup` has claimed the node.

`stratum-instance forum node exec -T node stratum status` exits 3 on a node
that has not been claimed yet (see
[`crates/stratum-node-cli/README.md`](../../crates/stratum-node-cli/README.md)). That is the expected state before `setup`,
not a fault, and the wrapper returns the 3 unchanged. After `setup` it exits
0, or 4 when the node is degraded (for example, with the signer down).

### A second tenant user beside the first: what this script touches

Prepare a second node with its own tenant user and its own `--state-dir`. Read
from the script, `prepare`, `add-slots` and `undo` for the second node leave
the first node's host records alone:

| Record | Why the second node's run does not touch the first's |
|---|---|
| Tenant user | `useradd` runs only for a user that does not exist yet (`stratum-host.sh:920-935`). The new user has a new home, and the home must not exist (`:926`) |
| Subordinate ranges | A new range starts above every existing `/etc/subuid` and `/etc/subgid` entry (`pick_subid_start`, `:508-513`). Any overlap with another entry is refused (`:499-502`). The node user's range is read, never changed (`:944-949`) |
| Lingering | Per user (`:989-990`) |
| Daemon files, data root, slice drop-in | Under the new user's home (`:996-1060`, `:1074-1118`). Every `docker` call goes to `/run/user/<new uid>/docker.sock` (`tdocker`, `:397-407`) |
| Loaded image IDs | Loaded into the new daemon only (`:1197-1211`) |
| Bridges | The parent is recorded only when this run creates it (`:1161`). Beside a running first node it already exists, so the second node never records it. `<parent>/<project>/…` are the second project's own (`:1165-1176`) |
| Slot images, mount points, mount units, `markers/` | Under the second node's `--slot-dir` and `--workspace-root`. Unit names come from the mount point (`:694`). `create_slot` refuses an existing image, mount point or unit (`:1278-1280`). The units are ordered against the new user's `user@<uid>.service` (`:1258-1267`), whose `.wants` directory is per UID (`:1326`) |

`undo` with the second node's state directory reads only that state file
(`:1521-1523`):

- Project records are undone only for the `--project` given (`:1530-1547`).
  Each recorded path is re-derived from the arguments, and a record that does
  not match is refused (`:1458-1464`, `:1483-1488`).
- Of the host-wide records, the user, ranges, lingering, daemon, data root,
  files, `bin/`, `.wants` and slice records are each checked against
  `--tenant-user`, or the home and UID derived from it, before anything is
  removed (`:1579`, `:1591`, `:1606`, `:1616`, `:1628`, `:1635`, `:1643`,
  `:1430`, `:1429`).
- **The one exception is images.** An `image host <id>` record names no user
  (`:1210`), and item 8 of `undo --host` runs `docker image rm` on the daemon
  of whatever `--tenant-user` is given (`:1559-1566`). Image IDs are content
  hashes, so both daemons hold the same IDs. If `stratum-host.sh undo --host`
  is run by hand with the second node's state directory and the **first**
  node's tenant user, it removes the first node's job images that no container
  is using. Through `stratum-instance` that cannot happen: the tenant user and
  the state directory always come from the same instance file. So run every
  `undo` for an instance through the wrapper.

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
