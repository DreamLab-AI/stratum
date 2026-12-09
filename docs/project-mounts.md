# Project mounts: host directories in one member's workspace

A host operator can bind existing project checkouts on the host into their own interactive workspace (or another named member's), at the path they have on the host, read-only by default and read-write per entry. `/workspace` stays the Stratum slot. Project directories are not part of the slot: a slot's wipe or reassignment never touches them.

Decision D17 in the [decision record](design/ADR.md). [Contract](expectations/project-mounts.md) (PM1 to PM24). Built and not yet run on a host.

## What it is, and what it is not

- **A host decision.** The list lives in a file that root writes on the host. Nothing in node policy, the admin API or a member's request reaches it.
- **Interactive workspaces only.** A member's entries are bound into that member's `workspace/1` container when it is created. Jobs (scheduled or application), wipe and check containers and other members' workspaces never get them.
- **Not tied to a slot.** Entries follow the member. A slot handed to someone else brings the new member's entries, not the old member's.
- **No new status surface.** No API reports a workspace's mounts. Inside the workspace, `findmnt` or `/proc/self/mountinfo` lists each project mount and whether it is `ro` or `rw`.

## The file

Start from [`deploy/examples/project-mounts.example.toml`](../deploy/examples/project-mounts.example.toml):

```toml
version = 1

[[mount]]
member = "did:nostr:<64 lower-case hex>"   # the member whose workspace gets it
source = "/srv/projects/example"            # an existing host directory
# destination = "/srv/projects/example"     # default: the source
# mode = "ro"                               # default; or "rw"
```

The runner reads the file once at start. Any fault stops it, with a message naming the file, the entry number, the member and the source. It never runs with part of the file. These are refused:

- **The file:** a symlink (when examined directly), anything but a regular file, more than 64 KiB, writable by group or others, not UTF-8, an unknown key, or a `version` other than 1.
- **`member`:** anything but `did:nostr:` followed by 64 lower-case hex digits.
- **`source`:**
  - a path that is not absolute and normalised (`.`, `..`, `//` or a trailing `/`)
  - `/`, a single top-level directory, or a home directory itself (`/home/<name>`)
  - anything under `/proc`, `/sys`, `/dev`, `/run`, `/etc`, `/boot`, `/root`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt` or `/tmp`
  - any component that begins with `.` (`.ssh`, `.local/share/docker`, `.git`)
  - a path that is, lies under or contains a host path the runner is configured with: the lease bridge and its project bridge directory (which holds the runner bridge), the slot root, the egress socket, the memory, gateway, telemetry, sidecar and skill directories, the floor file, and the cache, credential and member skill roots
- **`destination`:** the same path form, and any path that is, lies under or contains `/workspace`, `/tmp`, `/home/stratum`, `/cache`, `/run`, `/etc`, `/proc`, `/sys`, `/dev`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt`, `/boot` or `/root`. `/home/alice/proj` is accepted; `/home` is refused because it contains `/home/stratum`.
- **Across entries:**
  - more than 16 entries for one member
  - two entries of one member with the same or nested destinations, or with the same source
  - a source that lies inside another entry's source, for any member. Otherwise, through a read-write outer mount, a member could swap a component of the inner path for a link and redirect the inner bind the next time it is made.
  - Two members may name the same source.

`mode` is `ro` or `rw`, nothing else.

## How each entry is mounted

- One bind mount, `source` at `destination`, sent to the tenant daemon as `HostConfig.Mounts` with `ReadOnly` from the mode and `BindOptions` `{"Propagation": "private", "NonRecursive": true}`.
- **Read-only is the mount's own flag.** A write under a `ro` entry fails with a read-only file system error.
- **Non-recursive.** A filesystem mounted on the host beneath a source is not carried into the workspace. In a rootless daemon's user namespace, the kernel may refuse a non-recursive bind of a directory with a mount beneath it: the workspace create then fails with 502 `daemon_error`. Choose sources with no mounts beneath them; this is checked on the host run (PM24).
- **No `nosuid` or `nodev`.** The Engine API offers neither for a bind. The workspace's own hardening covers what they would: `no-new-privileges`, every capability dropped, and uid 65532, which cannot make a device node.
- **After the fixed mounts.** The checks above keep every destination clear of them.

## A changed file recreates the workspace

When the runner starts with a changed file (an entry added, removed, its mode or destination changed), each running workspace whose bind mounts differ is replaced by the next ensure (the next attach from the web terminal or `stratum attach`), never reused:

- the old container is removed and a new one created with the current list;
- tmux sessions end, and `/tmp` and the home directory are emptied;
- `/workspace`, `/cache` and the project directories keep their contents.

An attach that reaches a running workspace with other mounts, without an ensure first, is refused: 409 `workspace_unavailable`, field `mounts`. The same holds for every other mount: changing any of the runner's workspace mount flags now recreates each workspace at its next attach.

## What the operator must do

1. **Write the file outside `/etc` and `/run`**, for instance `/srv/stratum/project-mounts.toml`. The rootless tenant daemon keeps private copies of both, made when it started, and cannot bind a file written there afterwards. Make it owned by root, mode 0644 or 0600: `chown root:root`, `chmod 0644`.
2. **Check it on the host, as root:** `stratum-runner check-project-mounts --file /srv/stratum/project-mounts.toml`.
   - This runs every rule above except the relation to the runner's own paths, which only the runner knows.
   - It also refuses a file not owned by root, and a source that does not exist, is not a directory, has a symlink in any component or is not its own canonical path.
   - The runner cannot make these checks itself: in its container it sees neither the sources nor the file's real owner.
   - Build the binary on the host with `cargo build --release -p stratum-runner`.
3. **Give the tenant user access to each source.**
   - The tenant daemon binds as the tenant user, so every ancestor directory of each source must be searchable (`x`) by that user.
   - Inside the workspace, processes run as uid 65532, which is the host's subordinate uid (subuid start + 65531, from `/etc/subuid`). That uid needs read access (`r` and `x` on directories) to each source, and write access for an `rw` entry.
   - The simplest grant is an ACL, which leaves the owner unchanged: `setfacl -R -m u:<mapped 65532>:rwX <source>` and `setfacl -R -d -m u:<mapped 65532>:rwX <source>`. Use `rX` for a read-only entry.
   - Files written from the workspace belong on the host to that subordinate uid.
4. **Add the override and two variables** to the tenant env file, then recreate the runner with the extra file:

   ```
   STRATUM_PROJECT_MOUNTS_FILE=/srv/stratum/project-mounts.toml
   STRATUM_PROJECT_MOUNTS_RUNNER_PATH=/run/project-mounts/project-mounts.toml
   ```

   ```
   docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.workspace.yml \
     -f deploy/tenant-compose.defaults.yml -f deploy/tenant-compose.projects.yml \
     --env-file <tenant env file> up -d
   ```

   - With `stratum-instance`, append `tenant-compose.projects.yml` to `STRATUM_TENANT_OVERRIDES`.
   - The override binds only the file into the runner. The runner never mounts the project directories itself; it names them to the tenant daemon.
5. **Attach again.** The member's next attach recreates their workspace with the entries (see above).

To remove an entry, delete it, check the file and recreate the runner. To turn the feature off, leave both variables unset.

## Git in the workspace

- **Linked worktrees.**
  - A linked worktree's `.git` is a file naming `<repository>/.git/worktrees/<name>` by its host path, and the repository records the worktree's host path in turn.
  - Mount both the repository and each worktree, at their own paths (the default destination), read-write. Otherwise `git status` in the worktree fails.
  - The two are siblings (`/srv/projects/example` and `/srv/projects/example-feature`), never one inside the other, because nested sources are refused.
- **"Dubious ownership".**
  - Files owned on the host by the operator's uid show in the workspace as an unmapped uid (`nobody`), so git refuses to work in the repository.
  - Run `git config --global --add safe.directory /srv/projects/example` in the workspace.
  - The home directory is a tmpfs, so the setting is lost when the workspace is recreated: put it in a profile's projected settings, or repeat it.
  - Alternatively, give the checkout to the mapped 65532 on the host and grant the operator an ACL.

## Threats, in short

- **What a member can now do:**
  - read, and for `rw` entries write, the named directories
  - nothing beyond them: no other host path, no remount (no capabilities), no set-user-ID gain (`no-new-privileges`)
  - A member cannot add or widen an entry.
- **What a hostile repository can now do.** Its contents run as the member, in the workspace, with the member's access. A malicious checkout writable by the member (`rw`) can be altered, so the operator's own tools reading it on the host see those changes. Treat an `rw` project as shared with the workspace.
- **What a mistaken entry can do.** Expose more of the host than meant, within the rules above. The rules refuse the system trees, dot-directories, home directories themselves, and the runner's own paths, but not, for instance, `/srv/backups`. The runner names each entry it loaded in its start log. Read it.
