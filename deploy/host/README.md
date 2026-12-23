# Step 3b host preparation

`stratum-host.sh` prepares the target host for Step 3b, as the contract's
[Host preparation](../../docs/expectations/step-3b.md#host-preparation) section
sets out. It is a bash script that runs as root on the host itself, never in a
container. The repository holds no host-specific values. Every user, path and
file is an argument, or the environment variable named beside it.

It checks each item first and creates only what is missing. A second run
changes nothing and says so. It writes no cgroup delegation drop-in, never
deletes anything that existed before it ran, and never changes anything on the
host's rootful Docker daemon. The one thing it does there is a read-only list
of containers' mounts (`ps`, `inspect`) for `undo --with-bridges`, and only if
that daemon's socket exists.

## Commands

| Command | Root | Items | What it does |
|---|---|---|---|
| `check` | yes (it warns and mostly fails without root) | 1 to 11 | Read-only. Prints one `PASS`/`FAIL` line per item and the facts E3b.36 records: systemd version, cgroup version, delegated controllers, the tenant daemon's `docker info`, unit and lingering state, both users' subordinate ranges and whether they overlap, and the bridge ACLs. Exits 1 if any item fails. Item 7 is skipped when neither `--slot-dir` nor `--workspace-root` is given; item 8 is listed, not checked. Item 10 reports the installed federation relay (`--version` against `RELEASE_VERSION` beside the script, or `--release-version`; a stale, symlinked, non-root-owned or too-old binary fails it, no binary is `SKIP`). Item 11 applies D22 to the hub's configuration when `--hub-config` is given (see below); without it, item 11 fails on a host where `/etc/stratum/hub.toml` or the `stratum-hub.service` unit exists, and is `SKIP` only where neither does |
| `prepare` | required | 1–6, 8 | Checks each item in order and creates what is missing. It stops at the first item that fails, with the reason, and goes no further |
| `add-slots` | required | 7 | Makes the project's workspace slots up to `--slots` in total, at `--usable-size` usable bytes each, and, where `--auth-root`, `--cache-root` and `--member-skills-root` are given, each slot's directory under each. Existing slots are checked, never changed or removed |
| `remove-slots` | required | 7 | Removes only the slots named with `--slot` (repeatable), and their per-slot directories when empty. It reads no other record and touches no bridge directory. Safe on a node in service, for slots that are free |
| `member-dirs` | required | 9 | Makes `<memory dir>/<member hex>` for each `--member`, owned by the memory server's user. See "Member directories" below |
| `host-addresses` | no | — | Prints every global-scope address of the host as comma-separated CIDRs (IPv4 `/32`, IPv6 `/128`), the value of `STRATUM_EGRESS_HOST_ADDRESSES`. Read-only |
| `node-daemon check`, `node-daemon prepare`, `node-daemon load-image` | required | none | The **node** account's own rootless Docker daemon, which `prepare` does not make. See "The node account's daemon: `node-daemon`" below. **Not run on a host.** |
| `undo` | required | reverse | Reverses what `prepare` and `add-slots` recorded in the state file, newest first. It deletes nothing the script did not create. **It keeps the lease and runner bridge directories (and the project directory) unless `--with-bridges` is given**, and then removes one only if no container mounts it |

Each `prepare` line reads `checked`, `created`, `already present`, `would …`
(in a dry run) or `FAILED: <reason>`.

`--dry-run` works with `prepare`, `add-slots`, `remove-slots`, `member-dirs`
and `undo`. It prints each command it would run and changes nothing. In a dry
run, an item that depends on one still to be created is reported as not
evaluated. A dry run of `undo` or `remove-slots` ends with one line,
`would remove directories: <list>` (or `none`), so the list is not lost in a long
output; a directory that is not empty now but would be once the steps above are
done counts as emptied, and one that would stay is named on a second line,
`would also remove, if the steps above leave them empty: …`. It asks both
daemons for their containers, as a real `undo --with-bridges` does, so a bridge
that a container mounts is reported as refused in a dry run too.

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
| `--relay-bin PATH` | `STRATUM_RELAY_BIN` | check | The installed federation relay (default `/usr/local/bin/stratum-relay`), run with `--version` as the tenant user |
| `--release-version VER` | `STRATUM_RELEASE_VERSION` | check | Overrides the version in the `RELEASE_VERSION` file shipped beside the script (one line, root-owned, not writable by others; the release step bumps it and CI checks it against the workspace version). If neither is usable an `INFO` line gives the version and nothing is compared (not a pass) |
| `--hub-config PATH` | `STRATUM_HUB_CONFIG` | check | The hub's configuration (`/etc/stratum/hub.toml`). Given, item 11 runs; absent, item 11 fails if the host has a hub (`/etc/stratum/hub.toml` or `/etc/systemd/system/stratum-hub.service` exists) and is `SKIP` otherwise |
| `--hub-bin PATH` | `STRATUM_HUB_BIN` | check | The installed hub (default `/usr/local/bin/stratum-hub`). It must be a root-owned regular file, not a symlink, not writable by group or others; it is run as root (it reads the root-only configuration) with a clean environment and a 10 second limit |
| `--max-tenants N` | `STRATUM_MAX_TENANTS` | check | The node's `membership.max_tenants` from `stratum.toml`, 1 to 10000. The script does not read `stratum.toml`, so give the value; `--hub-config` needs it |
| `--rootful-socket PATH` | `STRATUM_ROOTFUL_SOCKET` | check, prepare | The rootful Docker socket the tenant user must not be able to write (default `/var/run/docker.sock`) |
| `--slot-dir PATH` | `STRATUM_SLOT_DIR` | check, add-slots, undo | Directory for the slot image files (created root-owned, 0700, copy-on-write off) |
| `--workspace-root PATH` | `STRATUM_WORKSPACE_ROOT` | check, add-slots, undo | Directory for the slot mount points and `markers/` (root-owned, 0755) |
| `--slots N` | `STRATUM_SLOTS` | check, add-slots | Total number of slots the project should have, 1 to 256 |
| `--usable-size SIZE` | `STRATUM_USABLE_SIZE` | check, add-slots | Usable bytes per empty slot (`limits.workspace_bytes_per_tenant`), for example `10GiB` or `1024MiB`. Suffixes are binary |
| `--auth-root PATH` | `STRATUM_WORKSPACE_AUTH_ROOT` | check, add-slots, remove-slots, undo | Root of the per-slot credential directories, `<PATH>/<slot>` (the runner's `--workspace-auth-root`). Created root-owned 0755 if missing; an existing one must be root-owned 0755 |
| `--cache-root PATH` | `STRATUM_WORKSPACE_CACHE_ROOT` | the same | Root of the per-slot cache directories (`--workspace-cache-root`) |
| `--member-skills-root PATH` | `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT` | the same | Root of the per-slot member skill stores (`--workspace-member-skills-root`) |
| `--memory-dir PATH` | `STRATUM_WORKSPACE_MEMORY_DIR` | check, member-dirs | The shared memory directory that holds `<member hex>/` (the runner's `--workspace-memory-dir`). It must already exist, owned by root and not writable by group or others: `member-dirs` refuses otherwise, because `install -d` follows a symlink and, as root, would change its target |
| `--memory-user NAME` | `STRATUM_MEMORY_USER` | check, member-dirs | The user that runs each member's `stratum-memory`; owns the member directories |
| `--gateway-dir PATH` | `STRATUM_WORKSPACE_GATEWAY_DIR` | check, member-dirs | The model gateway's per-member directory. Reported only: `stratum-gateway` makes its own |
| `--member HEX` (repeatable) | — | check, member-dirs | A member's key, 64 lower-case hex digits. The script cannot list members: you name them |
| `--slot NAME` (repeatable) | — | remove-slots | A slot to remove, such as `slot3` |
| `--node-socket PATH` | `STRATUM_NODE_DOCKER_SOCKET` | undo (with `--with-bridges`) | The node daemon's socket (default `/run/user/<node uid>/docker.sock`) |
| `--dry-run` | — | prepare, add-slots, remove-slots, member-dirs, undo | Print, change nothing |
| `--host` | — | undo | Also reverse the host-wide items: 8, the bridge parent, 5, 4, 3 and 2 |
| `--with-bridges` | — | undo | Also remove the lease and runner bridge directories and the project directory, unless a container on the tenant, node or rootful daemon mounts one (or a directory above or below it). Needs `--tenant-user` and `--node-user`. If a daemon cannot be listed, nothing is removed |
| `--delete-slots-with-tenant-data` | — | undo, remove-slots | Also delete slots that hold data or a marker. **Not reversible.** It never deletes the contents of a per-slot directory |

The directories the script creates or compares (`--tenant-home`,
`--bridge-parent`, `--state-dir`, `--slot-dir`, `--workspace-root`,
`--auth-root`, `--cache-root`, `--member-skills-root`, `--memory-dir`,
`--gateway-dir`) must be absolute and canonical: no symlinks, no `..` and no
trailing `/`. Their parent must already exist. The script creates only the last
component. The three per-slot roots must be separate: none equals or lies
inside another, `--slot-dir`, `--workspace-root`, `--bridge-parent` or
`--state-dir`, since `<root>/<slot>` would then name a slot's mount point or a
directory the script removes.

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
| Per-slot credential, cache and member-skill directories | `<auth-root>/slot<N>`, `<cache-root>/slot<N>`, `<member-skills-root>/slot<N>` (each root: root, 0755) | tenant-mapped 65532, 0700 |
| Member directory | `<memory-dir>/<member hex>` | the memory server's user, group tenant-mapped 65532's gid, 0750 |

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
| 5 | Tenant daemon | Copies both inputs once into a root-private staging directory (removed on exit; a symlink as an input is refused), verifies the checksums of the copies, uses only the copies, and checks that the extras match the engine version. `dockerd-rootless-setuptool.sh`, `dockerd-rootless.sh`, `rootlesskit` and `slirp4netns` must be in `<home>/bin` and match. Any other archive member must match if present; if absent it is listed, not failed. Installs the extras and slirp4netns into `<home>/bin`, links `<home>/bin/docker` to the host CLI, and runs `dockerd-rootless-setuptool.sh install` as the user. Then checks the unit is enabled, the data root is owned by the user, cgroup v2 with the systemd driver, `live-restore` off, and `seccomp` and `rootless` in the security options. It never overwrites an existing file that differs, and it never edits `daemon.json`: a complete install that fails a check is reported, not changed | Reversible (with `--host`): refuses while the tenant daemon has containers; otherwise the setup tool's `uninstall`, removal of the data root (which deletes the loaded images) and of the files it installed |
| 5 | Tenant cgroup slice | The runner bind-mounts the tenant manager's `user.slice` cgroup, which systemd only creates when a unit first lands in it, so on a fresh host and after every reboot the bind source is missing and the runner cannot start. Writes `<home>/.config/systemd/user/docker.service.d/stratum-slice.conf` (`Wants=user.slice`, `After=user.slice`) as the tenant user, reloads the manager and starts `user.slice` now. Then checks the slice directory exists and offers `cpu`, `memory` and `pids`. An existing drop-in that differs is refused, never rewritten. It runs on a host whose daemon was installed earlier too, so re-running `prepare` repairs an older preparation | Reversible (with `--host`, ahead of the daemon's own undo): removes the drop-in and its directory if empty. A running `user.slice` is left; it goes with the manager |
| 6 | Bridge directories | The bridge parent (if missing), `<project>/`, `lease/`, `runner/` with owners and ACLs | Reversible: `rmdir` of the project's directories, which must be empty. The parent is removed only with `--host` |
| 7 | Workspace slots | See below | Reversible while the slot is empty: stop and disable the unit, remove it, delete the image and the mount point, and rmdir the slot's per-slot directories if empty. With `--host`, the `user@<uid>.service.wants` directory is removed if enabling created it and it is empty |
| 9 | Member directories | `member-dirs` only: `<memory dir>/<member hex>`, one per `--member` | Not recorded: they hold a member's data. Nothing removes them today: `stratumd purge` deletes pod data only, and leaves these directories and the member's memory database ([D26](../../docs/design/member-retirement.md), draft) |
| 8 | Application images | `docker load` as the tenant user, fed on stdin. Image IDs that were not present before are recorded | Reversible (with `--host`): `docker image rm` of the recorded IDs |
| 11 | Hub credentials (D22) | Nothing; `check` only. Runs `stratum-hub --config <hub config> --check --max-tenants N`. The hub refuses any server of scope `node` (declared, or read so because it has no `scope`) that holds credentials, an `env_file`, any `env` value (the hub cannot tell which are secret) or a credential-shaped argument (D22 note, 21 December 2026), while N is above 1; plain arguments on such a server only draw a warning, printed under the item; the `FAIL` line carries its reason, naming D22, the server and `membership.max_tenants`. Its warnings about undeclared scopes are printed under the item | — |

**Item 11 and D22.** D22 ([agentbox-retirement.md](../../docs/design/agentbox-retirement.md#interim-hub-servers-with-file-credentials-outstanding)) says a node may not admit a second member while a node-shared hub server holds a file credential; the owner ruled on 20 December 2026 that the rule applies to node-shared hubs and is enforced through each server's declared `scope` and this check. To pass on a node that admits more than one tenant: set `membership.max_tenants = 1`; or move the credential into a per-installation application (`stratum app secret set`) and remove the `env_file`; or, only for a hub whose `socket_dir` is mounted into one member's workspace, declare `scope = "member"`. The check reads the files as they are now; nothing stops an operator from raising `max_tenants` later without running it again. The node cannot consult the hub when it admits a member, so `stratum invite create` prints this check's command (`stratum-hub --check --config /etc/stratum/hub.toml --max-tenants N`) on standard error for the administrator to run on the host.

### Slot creation (item 7)

For each missing slot, `add-slots`:

1. creates the slot directory if missing, with `chattr +C` on btrfs. On ext4
   and xfs a preallocated file has no copy-on-write. Any other filesystem stops
   the run. An existing slot directory on btrfs without the `C` attribute also
   stops it. An existing slot directory must be root-owned and not writable by
   group or others, and no directory above it may be writable by a non-root
   owner, or by group or others without the sticky bit; otherwise the run stops
   before any image is made. A named ACL entry that lets another user write raises the ACL mask, which `stat` reports as the group bits, so it is refused as group-writable;
2. creates the image exclusively (a unique `mktemp` file in the slot directory,
   hard-linked to `slot<N>.img` with `ln -T`, so a name that already exists,
   including a symlink raced into place, is refused and never followed), checks
   it is a regular, empty, root-owned file with one link, and re-checks its
   device and inode before every `fallocate` and `mkfs.ext4`. It then
   `fallocate`s the image (not sparse) at the usable size and runs `mkfs.ext4 -m 0 -E nodiscard,lazy_itable_init=0,lazy_journal_init=0` (disabling discard and lazy init so neither `mke2fs` nor `ext4lazyinit` punches holes into the preallocated file over a loop device);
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

### Per-slot directories (item 7)

The runner mounts a credential, a cache and a member-skill directory into each
slot's worker when it is given `--workspace-auth-root`, `--workspace-cache-root`
and `--workspace-member-skills-root`, and refuses the slot (and the wipe)
while `<root>/<slot>` is missing: the member is told the node has not prepared
the slot's directory. Give the same three paths to `add-slots`
(`--auth-root`, `--cache-root`, `--member-skills-root`, or
`STRATUM_WORKSPACE_AUTH_ROOT`, `STRATUM_WORKSPACE_CACHE_ROOT`,
`STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT`; `stratum-instance` reads them from the
instance file) and for every slot present or created it:

- makes each root if it is missing: root-owned, 0755, its parent must exist.
  An existing root must be a real directory (never a symlink) that is
  root-owned 0755, or the run stops: a root a member could write to would let
  one replace `<root>/<slot>` with a link;
- makes `<root>/<slot>` with `install -d -o <tenant-mapped 65532> -g <its group> -m 0700`
  and records it for `undo`. A directory that already exists is checked (a
  real directory, owner and group tenant-mapped 65532, mode 0700), never
  changed, and never recorded, so `undo` removes only what the script made. A
  symlink, or a directory with another owner or mode, stops the run.

`check` prints one `PASS` or `FAIL` line per slot per root. `remove-slots` and
`undo` remove a slot's directories only with an `rmdir` that fails on a
non-empty directory: they never delete a member's files. Wipe the slot first
(`stratum member wipe-workspace`, which empties the directories and leaves them
in place); a directory that still holds files is left, reported as failed, and
its record stays so that the same command finishes the job later.

### Member directories (item 9)

A member's `stratum-memory --socket <memory dir>/<member hex>/memory.sock`
creates that directory when it starts. The runner mounts it into the member's
workspace and refuses the workspace while it is missing, and it cannot make it,
because it has no mount of the memory directory. Without the directory a new
member's attach is refused with "the node's shared memory has no directory for
you". Make it before the member's first attach:

```sh
sudo -E stratum-host.sh member-dirs --tenant-user <tenant-user> \
    --memory-dir <memory dir> --memory-user <user that runs stratum-memory> \
    --member <member hex> [--member <another>] [--gateway-dir <gateway dir>]
```

Each directory is owned by `--memory-user`, with the group of tenant-mapped
65532 and mode 0750, so the memory server can bind its socket and the
workspace user can traverse. The memory directory itself must already exist and
be traversable by that workspace user, owned by root and not writable by group or others (the script refuses otherwise: `install -d` would follow a symlink swapped in there and, as root, change its target). One that exists is checked and never
changed; a different owner or mode stops the run. With `--gateway-dir` the
script reports whether `<gateway dir>/<member hex>` exists, and makes nothing
there: `stratum-gateway` makes its own. Nothing is recorded for `undo`.

With the directory in place, the member attaches with memory shown as
unavailable until their `stratum-memory` runs (`docs/guides/memory-grants.md`, step 4),
and connected afterwards. `check --memory-dir <dir> --member <hex>` prints a
`PASS` or `FAIL` line per member.

### `host-addresses`

`stratum-host.sh host-addresses` prints every global-scope address of the host
as comma-separated CIDRs, IPv4 as `/32` and IPv6 as `/128`, docker bridges
included (loopback and link-local are not global). It is the value of
`STRATUM_EGRESS_HOST_ADDRESSES`, which the egress service uses to refuse a
LAN range that covers the node host itself. `stratum-instance` computes the
same value when it starts the node project (below); use this command for a
deployment that does not use the wrapper. An address the host gains later is
not covered until the next start.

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

Wipe a slot with `stratum member wipe-workspace` before `undo` or
`remove-slots`, with the runner still up: the wipe empties it and removes its
marker, and the script then treats it as empty. Use `undo` only on a stopped or
trial project; to take one free slot out of a node in service, use
`remove-slots` (below).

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

**`undo --project` and a node in service.** Without `--with-bridges`, `undo
--project P` never touches the lease bridge, the runner bridge or the project
directory. For each recorded one it prints `kept (in service): <path>; pass
--with-bridges to remove` and carries on. That is by design, not a failure: it
does not change the exit status (alpha.20 removed the live lease directory
this way, which broke job leases until it was made again; it also ended with
exit 1, which read as a partial failure). The exit status is 1 only when
something that was asked for failed or was refused: a slot that holds data, a
directory that is not empty, a daemon that cannot be listed, a bridge a
container mounts.

`undo --project P --with-bridges` removes the bridges too, but first lists
the containers of the tenant daemon, the node daemon (`--node-user`, through
its socket, `/run/user/<uid>/docker.sock` or `--node-socket`) and, if its
socket exists, the rootful daemon, and refuses each bridge directory while any
container has a mount whose source is that path, below it or above it. If a
daemon cannot be listed or inspected, it refuses them all and removes nothing
(fail closed). It needs both `--tenant-user` and `--node-user`. Stop the node
and tenant projects first, then `undo --project P --with-bridges`.

To remove **one slot from a node in service**, use `remove-slots`:

```sh
sudo -E stratum-host.sh remove-slots --dry-run --slot slot3     # then without --dry-run
```

It runs the same removal as `undo` for the named slots of `--project` only
(the unit, image, mount point, marker and per-slot directories), reads no
other record, and refuses a slot that holds data or a marker unless
`--delete-slots-with-tenant-data` is given. A name the state file does not
record, whose image or mount point exists, is refused as not made by this
script. Afterwards take the slot out of `STRATUM_SLOTS` in the tenant env file
and recreate the runner. In `stratum-instance`, `<instance> host remove-slots
--slot slot3` passes the instance's directories and roots.

`undo --host` reverses the host-wide items, and only once no project's records
remain.

## The node account's daemon: `node-daemon`

**Not run on a host.** The command is covered by `deploy/host/tests/stratum-node-daemon-test.sh`, which runs the real script against stubs (no root, no Docker, no systemd); every statement below about what Docker's own setup tool or `systemd` does is read from their documentation and not observed.

`prepare` makes the **tenant** account's daemon and never the node account's, which has been made by hand. `node-daemon` is a separate command word (`stratum-host.sh node-daemon <check|prepare|load-image>`, or `stratum-instance <instance> host node-daemon ...`, which passes it only `--node-user`, `--state-dir` and `--node-socket` from the instance file). `check`, `prepare` and `undo` do not reach its code.

| Sub-command | What it does |
|---|---|
| `check` | Read-only, but, like `host check`, it stages copies of the two inputs in a root-private directory under `/tmp` when they are given, and removes them on exit. One `PASS`, `WARN` or `FAIL` line each for `linger` (lingering on and `user@<uid>.service` active), `cgroups` (cgroup v2 unified and the user manager's cgroup readable; the delegated controllers are listed, and ones that are not delegated are noted, never failed), `files` (the five files in the node user's own `bin`, and, when `--rootless-extras` and `--slirp4netns` are given, their checksums) and `daemon` (user unit enabled, then `docker info` as the node user: cgroup v2, systemd cgroup driver, seccomp, rootless, data root owned by the node user). Exit 1 on any `FAIL`. For a daemon this command did not make, `linger`, `files` and an unenabled unit are `WARN` and the item passes (the daemon works, and nothing here may change it); only a daemon that does not work fails. An engine version newer than the daemon's, and live-restore on, are `WARN` for any daemon |
| `prepare [--dry-run]` | Only when the node account has **no** daemon (no user unit file, no socket, no enabled or active `docker.service`), or has this command's own unfinished install (see below). Order: refuse if the node user can write the rootful Docker socket; check each file that would be installed and stop at one that exists and differs; enable lingering (typed in the guided flow) and wait for the user manager; read the user manager's cgroup (it writes no drop-in); make `~/bin` and install the extras and `slirp4netns` into it **as the node user**, from a pipe; run `dockerd-rootless-setuptool.sh install` as the node user; run `check` |
| `load-image --image-sha256 HEX FILE [--dry-run]` | Loads one archive into the node account's daemon. See "Loading an archive" below |

**A daemon that is already there is never changed.** If the node account has one that this command did not record, `prepare` prints `already present, nothing changed` when it passes `check`, and otherwise refuses (exit 1, `REFUSED`) and changes nothing. It never reinstalls, reconfigures, enables, starts or restarts a daemon it did not make, and it never stops one. **The one exception** is its own unfinished install: if the record file says this command ran the setup tool, and the unit is neither enabled nor running, `prepare` runs Docker's setup tool again, but only if the unit is the one this command's tool wrote (an `nd-unit-written` record, which is written only **after** the tool ran, and only if there was no unit before it and there is one now; and an `ExecStart=` that starts `dockerd-rootless.sh` from the node user's own `bin`) and the install was never recorded as finished. A finished install has an `nd-done` record, and **once it exists nothing resumes or starts anything**: a daemon someone later disabled and stopped on purpose stays stopped (`prepare` refuses it), and a unit written by hand after a run that never reached the tool is never started. Upstream's tool (`dockerd-rootless-setuptool.sh`, as read in the moby repository, not run) writes the unit file, starts the service, and enables it last; it skips a unit file that already exists, and so a failure when the service starts leaves the unit and a rerun finishes the job. A daemon that is enabled or running is never run through the tool again, even one this command made.

**What the checks require, and where each comes from.** `docker info` reporting cgroup v2, seccomp and rootless, with a socket and data root owned by the node user: what a rootless Moby on systemd with cgroup v2 reports by default, which is what the host records say the live daemons are (`docs/evidence/step-4f/alpha24-host-run.md`: "two container daemons ... both rootless Moby, on systemd with cgroup v2"). **The records do not state the node daemon's cgroup driver, seccomp setting or data-root owner**; those three are the expected defaults for that combination and were not read from a live node, so a live node that differs would be refused. Not required, only reported: **live-restore** (it is the tenant daemon's rule, because the tenant's job containers are meant to stop with it; no record shows what the node's daemon has), **engine version** (an engine upgrade leaves the old daemon running until a restart, which this command never does), and **cpu, memory and pids delegation** (the node project's Compose file sets no limit; the tenant account needs them for jobs, and item 1 of `check` is where that is checked). To delegate more controllers, which is a host change for you to make: a drop-in `/etc/systemd/system/user@.service.d/delegate.conf` with `[Service]` and `Delegate=cpu cpuset io memory pids`, then reload systemd and restart the user manager (Docker's rootless tips; see `docs/evidence/step-3/design-facts.md`, 5.2).

**What it records.** In its own file, `$STATE_DIR/stratum-node-daemon.state` (root, 0600), never in `stratum-host.state`, so `undo` does not know it: `nd-linger` (only when it turned lingering on), `nd-dir`, `nd-file`, `nd-dataroot`, `nd-unit`, `nd-rootless`, `nd-image`, and four that say what happened rather than what was made: `nd-unit-written` (the tool left a unit that was not there before), `nd-done` (the setup tool ran to the end, or a later run found the recorded install complete; written as soon as the tool succeeds, so a wait or check that fails afterwards does not make the install resumable) and `nd-loading <sha256>` (a load with tags to expect has begun and not yet passed its tag check: a rerun is refused until you look, because a tag outside the list may already be in the daemon where a rerun would not see it) and `nd-refused <sha256>` (a load of that archive added or moved a tag outside the images the flow expected; the images are still in the daemon, so the archive is refused on every later run until you remove them and delete the line). The records that name something are written **before** it, so a kill leaves a record for something absent (harmless) rather than something present with no record; the ones that say what happened are written after, because they are only true then. With no unit, socket or enabled or active unit left, a fresh install first clears a stale `nd-done` and `nd-unit-written` (a hand removal that kept the file). **There is no `node-daemon undo`**: removing a daemon safely means never stopping one that has running containers, and removing the unit, the data root and lingering only if they were made here, which is not small. To remove one by hand (the account has no login shell, so act as it from the root shell, with the runtime directory and bus named): first make sure nothing on it is needed, then `runuser -u <node user> -- env XDG_RUNTIME_DIR=/run/user/<uid> DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/<uid>/bus systemctl --user stop docker.service`, the same with `<node user home>/bin/dockerd-rootless-setuptool.sh uninstall` (its `PATH` must start with that `bin`), then the data root: `runuser -u <node user> -- env XDG_RUNTIME_DIR=/run/user/<uid> <node user home>/bin/rootlesskit rm -rf <node user home>/.local/share/docker` (Docker's own way to remove a rootless data root, read from its documentation and not run here). **Delete everything under the node home as the node user, never as root, and never with `rm -rf` run by root.** The data root holds files owned by the account's subordinate user IDs, which the node user can remove only from inside its own user namespace (that is what `rootlesskit rm` is for), which tempts an operator to run `rm -rf` as root; but the node user owns every directory under its home and can plant a symbolic link in the path (`~/.local/share` pointing at `/var/lib`), so root's `rm -rf <home>/.local/share/docker` would then remove the rootful daemon's `/var/lib/docker`. `loginctl disable-linger <node user>` is run as root only if `nd-linger` is in the record file. Last, delete the record file `$STATE_DIR/stratum-node-daemon.state` (or at least its `nd-rootless`, `nd-unit`, `nd-unit-written` and `nd-done` lines): a stale record makes a later run treat a fresh hand-made unit as its own. The file also blocks the `rmdir` of the state directory by `undo --host`, as the guided flow's own file does.

**No root read of the node home.** Every probe, hash, copy and run under the node user's home is the node user's own, through the same `runuser` with a clean environment and a constant `PATH` as `as_node`; tools whose answer root acts on are named by absolute path. `XDG_RUNTIME_DIR` is `/run/user/<uid>`, which lingering keeps in existence; the node account stays `nologin`.

### Loading an archive

`load-image` is for an archive that has already been checked by digest, and it checks it again, on a private copy, so that the digest checked is the digest of exactly the bytes the daemon is given:

1. Every directory from `/` to the archive's directory must be a real directory owned by root and not writable by group or others (no sticky-bit allowance). Otherwise it refuses: anyone who could write there could replace the file.
2. The file is opened **once**. bash cannot pass `O_NOFOLLOW`, so the guarantee comes from step 1 (no one else can plant a link in that directory) and from `stat -L` on the open descriptor, which must say a regular file, owned by root, not writable by group or others, with one hard link.
3. The open file is copied once into a new root-private directory (`.load.XXXXXX`, mode 0700, under `--state-dir`, not `/tmp`, which may be memory), and the digest is taken **of that copy**. A mismatch loads nothing and the copy is removed. The original is not read again. This matters because root cannot always believe `stat`: a file system that reports false owners or modes (FUSE with `allow_other`, NFS, a loop mount of a file a user owns), or a writer that kept the file open before it was moved into place, can change the bytes between a check and a later read. With a copy there is no later read of the original.
4. The copy is piped to `docker load`, run as the node user on stdin, so the node user is never given a path or a descriptor of the original (it was closed before the daemon is called), and the copy is removed afterwards. Whatever happens to the original after step 3 changes nothing. (Earlier drafts hashed the open file and then read it again for the pipe, with a second hash after the load; that could only report a change after the images were already loaded, so it was removed.)

**The copy is bounded.** It is `head -c <size>` of the open descriptor under a 300 s timeout, and the run refuses unless the copy is exactly the size the file had when it was opened, so a writer that keeps appending, or a source that never ends, cannot fill the disk or hang the run (the digest then still decides). An empty `--expect-image` list (a hand-run `load-image`, or a profile that resolves no tagged image) means no tag check at all; the guided flow always passes the node project's tags.

**Disk space.** The copy needs the archive's size free on the file system that holds `--state-dir`, plus 64 KiB; the command checks first and refuses, loading nothing, with how much it needs. A kill (not a normal exit or a failure) can leave a `.load.*` directory with the copy in it; the next `load-image` removes any such directory that is root's, mode 0700 and over two hours old (a younger one may be a load in progress), so it does not block `undo --host`'s `rmdir` for long. It holds only the archive.

**What changed.** The command lists the node daemon's images (`repository:tag` and full ID, each line checked against that exact shape: root does not word-split, glob or trust anything else the daemon prints) before and after. New image IDs are recorded as `nd-image`. It says `already present` only when the load added no image **and moved no tag**; a tag that now names another image is printed as `tag MOVED <repo:tag> from <old> to <new>`. With `--expect-image REPO:TAG` (the guided flow gives one for each image the node project resolves to), a tag the load added or moved that is not in the list fails the run after the load, and says so: the images are loaded and this command cannot unload them, since removing one can break what uses it. A `docker load` that fails part-way likewise says that images may already be loaded, and names what appeared. If the images can then be listed and nothing new appeared, the `nd-loading` record is dropped (a transient failure such as a stopped daemon needs no hand edit); if a tag outside the list appeared, the archive is recorded as `nd-refused` by name; if images or tags appeared that are all within the list, `nd-loading` is kept for someone to look at the partial load, because a partial load is not one to pass unseen. Everything the node daemon prints, and what the setup tool prints (it lives in the node user's own `bin`; only the first 256 KiB of what it prints is kept, and a tool that prints more is stopped and counted as failed, its own files being unlimited), is shown with anything but printable ASCII replaced by `?`. **If the archive added a tag outside the list, running it again does not pass:** the images are already there so a repeat would add nothing, so the digest is recorded as `nd-refused` and refused until the images are removed as the node account and that line is deleted.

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
   `undo --project <trial> --with-bridges` (without the flag the bridges are
   kept). A runner that stops cleanly removes its own `runner.sock` (from
   `0.1.0-alpha.6`); one that was killed leaves it, and `undo` then refuses the
   `runner/` directory as not empty. With the tenant project down, remove that
   one socket by hand and run `undo` again. To remove a single free slot from a
   project in service, use `remove-slots --slot <name>`.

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

# with per-slot directories: add --auth-root <auth-root> --cache-root <cache-root>
#   --member-skills-root <member-skills-root> to add-slots, check, remove-slots and undo

# take one free slot out of a running project
sudo -E deploy/host/stratum-host.sh remove-slots --dry-run --slot slot2 \
    --slot-dir <slot-dir> --workspace-root <workspace-root>

# remove the trial project's slots (empty ones only); its bridges are kept
sudo -E deploy/host/stratum-host.sh undo --dry-run \
    --slot-dir <slot-dir> --workspace-root <workspace-root>
sudo -E deploy/host/stratum-host.sh undo \
    --slot-dir <slot-dir> --workspace-root <workspace-root>
# ... and its bridges too, with both projects down
sudo -E deploy/host/stratum-host.sh undo --with-bridges \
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
| `stratum-instance <instance> host <check\|prepare\|add-slots\|remove-slots\|member-dirs\|host-addresses\|undo> [options]` | `check`, then, as root, `$STRATUM_RELEASE_DIR/deploy/host/stratum-host.sh` with the options in the table below |
| `stratum-instance <instance> egress <install\|check> [--dry-run]` | The egress proxy's unit, as root: see "The egress proxy's unit" below |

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
  - a runner or lease bridge, state directory, slot directory, workspace
    root or per-slot root (`STRATUM_WORKSPACE_AUTH_ROOT`,
    `STRATUM_WORKSPACE_CACHE_ROOT`, `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT`)
    that is equal to, or lies inside, one of the other file's. The workspace
    root is bind-mounted recursively, so one inside another would carry the
    other node's slot mounts into its runner;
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
| `--auth-root`, `--cache-root`, `--member-skills-root` | `STRATUM_WORKSPACE_AUTH_ROOT`, `STRATUM_WORKSPACE_CACHE_ROOT`, `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT`, if set: the same keys the tenant project reads, so the script makes and removes what the runner mounts | check, add-slots, remove-slots, undo |
| `--memory-dir`, `--gateway-dir` | `STRATUM_WORKSPACE_MEMORY_DIR`, `STRATUM_WORKSPACE_GATEWAY_DIR`, if set | check, member-dirs |
| `--node-socket` | `STRATUM_NODE_DOCKER_SOCKET`, if set | undo |

The caller may not pass these options. The wrapper refuses them, because the
instance file sets them. It also removes the matching `STRATUM_*` variables
from the script's environment, so a value left exported in the shell cannot
stand in for the instance's. A list of slot names in `STRATUM_SLOTS` would
otherwise stop the script.

The host-wide inputs are passed through, as options or environment variables,
exactly as for this script alone: `--rootless-extras`, `--slirp4netns` and
their SHA-256, `--image`, `--rootful-socket`, `--tenant-shell`, `--dry-run`,
`--host`, `--with-bridges`, `--delete-slots-with-tenant-data`, and for the
commands that take them `--slot`, `--member` and `--memory-user`.

### The host's own addresses: `STRATUM_EGRESS_HOST_ADDRESSES`

The egress service refuses a LAN range that covers an address of the node's own
host, which only the host can list. When it starts the node project (`up`,
`create`, `start`, `restart`, `run`), the wrapper reads the host's global-scope
addresses with `ip -o addr show`, IPv4 as `/32` and IPv6 as `/128`, docker
bridges included, and sets `STRATUM_EGRESS_HOST_ADDRESSES` for that project
(and for the configuration check that precedes it), as comma-separated CIDRs.
An instance file that has a `STRATUM_EGRESS_HOST_ADDRESSES=` line, even an empty
one, decides for itself and the host is not read. If the addresses cannot be
read, or the host has no global-scope address, the node is not started: set the
line by hand. The value is read at start; an address the host gains later is not
covered until the node project is restarted. A line in the file is checked by the rule the node and the egress service
apply to it (`parse_host_addresses` in `stratum-node-core`): comma-separated CIDRs,
blank entries ignored, each in the canonical text of
its family (IPv4 with no leading zeros; IPv6 in lower case, with no leading zeros
in a group and the longest run of zero groups written `::`, as `ip` prints it; a
mapped address as `::ffff:192.0.2.1`), a prefix of 0 to 32 (IPv4) or 0 to 128
(IPv6) written without a leading zero, and no address bit set below the prefix.
`192.0.2.7/32` and `2001:db8::7/128` pass; `192.0.2.7/24` (host bits set),
`2001:DB8::7/128` and an address with no prefix are refused, as they would stop
the node starting. `stratum-host.sh host-addresses` prints the same value for
a deployment without the wrapper.

### The egress proxy's unit

`stratum-egress-proxy@.service` is a systemd template for the host-side egress
proxy (`/usr/local/bin/stratum-egress-proxy`) that `network_mode: none`
workspaces reach over a Unix socket. The instance name is the `%i`: it serves
`/var/lib/stratum-egress-<instance>/egress.sock` (mode 666), and the instance
file's `STRATUM_WORKSPACE_EGRESS_SOCKET` must be that path.

- `stratum-instance <instance> egress install [--dry-run]` copies the release's
  unit to `/etc/systemd/system` (`$STRATUM_UNIT_DIR` moves it, for tests), runs
  `systemctl daemon-reload` and `systemctl enable --now
  stratum-egress-proxy@<instance>`. It refuses an instance whose socket
  setting is another path, and a unit file at the destination that did not come
  from this script (first line differs); it replaces an older copy of its own.
  `--dry-run` prints what it would do.
- `stratum-instance <instance> egress check` prints `PASS` or `FAIL` for the
  socket path, the installed unit (same content as the release's), the
  `stratum-egress` user, that the service is enabled and running, and that the
  running process belongs to that user (a unit copied by hand and reloaded
  without a restart still runs as the old account), and exits 1 on any `FAIL`.
  If a group named `stratum-egress` already exists without the user, `egress
  install` makes the user in that group (`useradd -g`).

The unit runs as the fixed system user `stratum-egress`, not as the shared
`nobody` account and not as a `DynamicUser`: a dynamic user's state directory
sits under the root-only `/var/lib/private`, so the tenant daemon could not
reach the socket to mount it. `egress install` makes the user when it is
missing (`useradd --system --user-group --no-create-home`, shell `nologin`),
uses an existing one as it is, and refuses one that is uid 0; every instance on
the host shares it. `egress check` fails while the user does not exist. On an
install that ran as `nobody`, run `egress install` again after the upgrade: it
replaces the unit and restarts the service, and systemd gives the state
directory to the new user at that start. The socket is kept out of `/run`
and `/etc`, where a rootless daemon has private copies. The proxy's built-in
allowlist applies unless `/etc/stratum/egress-<instance>.env` names more:

```sh
# /etc/stratum/egress-<instance>.env  (optional; the unit ignores it if absent)
STRATUM_EGRESS_PROXY_ARGS=--allowlist-file /etc/stratum/egress-<instance>.allow
```

then `systemctl restart stratum-egress-proxy@<instance>`. The allowlist file is
named only through that variable because a missing file stops the proxy.
`--allowlist-file` is repeatable, so a skills list and an operator list can be
named together. A single-operator node that needs open web access sets this
instead (see [workspace defaults](../../docs/guides/workspace-defaults.md#open-egress-for-a-single-operator-node)):

```sh
STRATUM_EGRESS_PROXY_ARGS=--allow-any-public-host
```

The journal then shows `egress mode: any public host` at each start. After
`install`, recreate the tenant runner so it mounts the socket.

### One instance per socket: lock files and exit status 75

`stratum-memory`, `stratum-egress-proxy` and `stratum-sidecar-relay` take an
exclusive advisory lock (`flock`) on a lock file before they touch any socket
path, and remove a socket only while they hold it. An operator will now see:

| Service | Lock file | Notes |
|---|---|---|
| `stratum-memory` | `<memory dir>/<member hex>/memory.sock.lock`, and `<grant socket>.lock` with `--grant-socket` | Beside each socket; taken before the database is opened |
| `stratum-egress-proxy@<instance>` | `/var/lib/stratum-egress-<instance>/egress.sock.lock` | Beside the socket |
| `stratum-sidecar-relay` | `<socket_dir>/.sidecar-relay.lock` (`/var/lib/stratum-sidecars/` in the shipped unit) | One lock for every sidecar socket |

Each file is empty, mode `0600`, owned by the user the service runs as, and is
never removed. If a second instance is started against a served socket (a
mistyped command, a duplicated unit), it prints
`refusing to start: <lock file> is held: the service is already served by another process`
and exits **75** (`EX_TEMPFAIL`); the first keeps its socket and keeps
answering. Every other start-up failure exits 1, so a unit can tell a
duplicate from a fault; add `RestartPreventExitStatus=75` to a unit that
should not retry it. `stratum-gateway` takes its own lock files with the same
code but still exits 1.

A file left behind by a killed process has no holder and does not block the
next start, so `systemctl restart` is unaffected. A binary from before this
release takes no lock: during the restart that installs this release, stop
the old process before the new one starts (systemd does). A service running as
root in a directory owned by an unprivileged account creates the file as root
(0600), so the directory's owner cannot hold or read it; a service without
`CAP_DAC_OVERRIDE` that does not own the directory cannot create it, and fails
naming the file.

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
STRATUM_RELEASE_DIR=/opt/stratum-releases/v0.1.0-alpha.30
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

## The tenant user's home: nothing is written or read as root

The tenant daemon user owns its home, and after a container escape it is not
trusted. `prepare` therefore makes `~/bin` with `mkdir` run as that user (a root
`install -d` follows a final symlink and gives its target to the tenant user),
and hashes or reads any file in that home (`~/bin/*`, the cgroup-slice drop-in)
through the tenant user, with absolute tool paths, a 60 s timeout on a hash and,
for text, a 4 KiB read under a 10 s timeout. A swapped FIFO or a symlink to an endless file then
stalls or fills a process of the tenant's own, not the operator's root shell.
Undo already removed these paths as the tenant user.

`undo --with-bridges` compares each container's mount source with the bridge
path both as written and with every symlink resolved (`realpath -m`), so a
container that mounts a bridge through a symlinked parent or a symlink to it
blocks the removal like one that names it directly.

## Unit hardening

What each service needs, and so what its unit keeps. A line is here only
because the service's own code or `ExecStart` shows it is safe.

| Unit | Added | Why it is safe |
|---|---|---|
| `stratum-sidecar-relay.service` | `CapabilityBoundingSet=CAP_SYS_ADMIN CAP_SYS_PTRACE CAP_CHOWN CAP_FOWNER` | `setns(CLONE_NEWNET)` needs `CAP_SYS_ADMIN`; opening `/proc/<pid>/ns/net` of another user's process needs `CAP_SYS_PTRACE`; the sockets are chowned to `socket_owner` (`CAP_CHOWN`) and then chmodded, which root can no longer do on a file it has given away without `CAP_FOWNER`. The Docker socket and the state directory are root-owned, so no `CAP_DAC_OVERRIDE`. |
| | `LimitNOFILE=8192`, `TasksMax=2048`, `MemoryMax=512M`, `LimitCORE=0` | Two descriptors a relayed connection. The workers (one a core), the blocking pool (512) and a thread per container connect (up to 512 more) stay under it; a thread that cannot start aborts the relay, so the cap is set above the worst case. |
| | `ProtectKernelTunables/Modules/Logs`, `ProtectClock`, `ProtectControlGroups`, `PrivateDevices`, `RestrictRealtime`, `RestrictSUIDSGID`, `LockPersonality`, `SystemCallArchitectures=native`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `RestrictNamespaces=net` | The relay reads `/proc/<pid>/cgroup` and `/proc/<pid>/ns/net`, makes Unix and TCP sockets and calls `setns` with `CLONE_NEWNET` only. Left out on purpose: `RestrictNamespaces=yes`, `PrivateNetwork`, `ProtectProc=`/`ProcSubset=` (each stops every `container =` target). |
| `stratum-hub.service` | `LimitCORE=0`; `CapabilityBoundingSet=CAP_CHOWN CAP_SETUID CAP_SETGID CAP_KILL` | The hub holds `env_file` secrets in memory. `CAP_CHOWN` gives sockets and server homes to their owners; `CAP_SETUID` and `CAP_SETGID` drop a child to its `user` and `group`; `CAP_KILL` lets the hub signal the process group of a server run as another user, to stop a hung server and sweep what a session leaves behind (the alpha.22 tag's unit lacks it; add it in a drop-in there). |
| `stratum-relay.service` | `User=stratum-relay`, empty `CapabilityBoundingSet`, `ProtectSystem=strict`, `ProtectHome`, `PrivateDevices`, `PrivateTmp`, `RestrictNamespaces`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `LimitNOFILE=2048`, `TasksMax=512`, `MemoryMax=512M`, `LimitCORE=0` | The relay reads a certificate and a key, binds one TCP port of 1024 or above, writes no file and keeps at most 256 connections and 4,096 events in memory. `AF_UNIX` is for the runtime's own signal handling. The address and the two paths come from `/etc/stratum/relay.env` (example `deploy/examples/relay.example.env`). Not run under `systemd-analyze verify` or on a host where these notes were written. |
| `stratum-telemetry.service` | `LimitCORE=0`, `RestrictSUIDSGID`, `LockPersonality`, `ProtectKernelModules`, `ProtectKernelLogs` | Safe whoever the unit runs as. Not added, so a node without the `User=` drop-in keeps working: an empty `CapabilityBoundingSet` (root would lose the right to read a 0600 key owned by the operator), `ProtectHome`, `PrivateDevices`, `ProtectSystem=strict`, `RestrictAddressFamilies` (the probe's netlink and device use is not known). Put account-specific lines in the same drop-in as `User=`. |
| `stratum-egress-proxy@.service` | `User=stratum-egress` | See above. The unit's other lines (empty capability set, `LimitCORE=0`, `LimitNOFILE`) were already in place. |

**Not run on a host.** `systemd-analyze verify` was not available where these
were written, and no `container =` target was exercised. Before a release that
carries the relay unit, start it on a host with one container target and one
TCP target and read a byte through each: a wrong capability set fails every
netns connect at runtime, not at start.

## Tests

`deploy/host/tests/stratum-instance-test.sh` and
`deploy/host/tests/stratum-host-test.sh` need no root, no Docker daemon and no
real user, and change nothing outside a temporary directory (`TMPDIR` moves it).
`stratum-memory-provision-test.sh` runs `deploy/stratum-memory-provision.sh` with a
fake `docker` (it also checks that the log settings precede the password line), `stratum-memory-backup-test.sh` runs `deploy/stratum-memory-backup.sh` with a
fake `docker` and a fake `age`, and `refresh-lock-test.sh` runs the stale-version guard of
`deploy/refresh-lock.sh` on a copy of the files that name the version.
The first stubs `runuser`, `getent`, `useradd`, `ip` and `systemctl` on `PATH`. The second
sources `stratum-host.sh` (which runs `main` only when executed) in a subshell
per case and replaces the functions that reach the host, then lets everything
else, including each `rmdir`, `rm` and state-file write, run on files in the
temporary directory. `deploy/host/tests/stratum-node-daemon-test.sh` does the
same for `node-daemon`: it runs the real script against stubs for `runuser`,
`systemctl --user`, `loginctl` and the docker CLI, with a real tarball, real
SHA-256s, the real single open, the private copy and its hash for `load-image`, and the
wrapper's passthrough. Set `HOST_TEST_HUB_BIN` to a built `stratum-hub` to run item 11's cases
against the real binary as well as a stand-in. CI runs all six, after `shellcheck -S warning` on every
shell file under `deploy/`.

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
- the per-slot directories under a real rootless tenant daemon: that the runner
  accepts `<root>/<slot>` made as tenant-mapped 65532 with mode 0700, and that a
  wipe empties and keeps them;
- `undo --with-bridges` against the real daemons: that `docker inspect` on the
  rootless node and tenant daemons names a bridge's host path as the mount
  source, so a running node's bridges are refused (the tests replace the three
  container listers);
- `member-dirs` with a real memory server: that the server binds its socket in
  the directory the script made, and the workspace user can traverse it;
- the egress unit under systemd (`systemd-analyze verify`, the socket's reach
  from the tenant daemon, the optional environment file for the allowlist);
- `host-addresses` and the wrapper's node start on a host with docker bridges,
  IPv6 and point-to-point links.
