# Project mounts: host directories in one member's workspace

A host operator can bind existing project checkouts on the host into their own interactive workspace (or another named member's), at the path they have on the host, read-only by default and read-write per entry. `/workspace` stays the Stratum slot. Project directories are not part of the slot: a slot's wipe or reassignment never touches them.

Decision D17 in the [decision record](../design/ADR.md). [Contract](../expectations/project-mounts.md) (PM1 to PM36). Run on a host in part at `0.1.0-alpha.20` ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)): PM22 to PM24 and the refusals and accepts of PM31 passed on one rootless host. Not run there: the host check `check-project-mounts` (PM20), the control that a second member gets none of the entries (PM14), and, at that run, the API answer `reused: true` (PM31, which was inferred from an unchanged worker). The field is exposed from `0.1.0-alpha.24` in the attach answer and as a line on standard error from `stratum attach`, and a host run at `0.1.0-alpha.24` read it through the client on a throwaway member (`new`, `reused`, `new` after a drift, `reused`; [record](../evidence/step-4f/alpha24-host-run.md#alpha24-check1)), not yet with a real member's worker.

## What it is, and what it is not

- **A host decision.** The list lives in a file that root writes on the host. Nothing in node policy, the admin API or a member's request reaches it.
- **Interactive workspaces only.** A member's entries are bound into that member's `workspace/1` container when it is created. Jobs (scheduled or application), wipe and check containers and other members' workspaces never get them.
- **Not tied to a slot.** Entries follow the member. A slot handed to someone else brings the new member's entries, not the old member's.
- **No new status surface.** No API reports a workspace's mounts. Inside the workspace, `findmnt` or `/proc/self/mountinfo` lists each project mount and whether it is `ro` or `rw`.

## The file

Start from [`deploy/examples/project-mounts.example.toml`](../../deploy/examples/project-mounts.example.toml):

```toml
version = 1
# max_per_member = 32  # optional, defaults to 16

[[mount]]
member = "did:nostr:<64 lower-case hex>"   # the member whose workspace gets it
source = "/srv/projects/example"            # an existing host directory
# destination = "/srv/projects/example"     # default: the source
# mode = "ro"                               # default; or "rw"
```

Set `max_per_member` above the first `[[mount]]` to choose a limit from 1 to 32 for this runner. Each member has an independent count. Read-only entries and writable entries both count. The 64 KiB file limit still applies. Older runners reject the new key, so upgrade the runner and host checker together before using it.

The runner reads the file once at start. Any fault stops it, with a message naming the file, the entry number, the member and the source. It never runs with part of the file. These are refused:

- **The file:**
  - a symlink (when examined directly), anything but a regular file, more than 64 KiB, writable by group or others, not UTF-8, an unknown key, or a `version` other than 1
  - an owner, as the runner sees it, that cannot be host root. Under a rootless daemon host root shows as the overflow uid (65534), so the runner accepts only that. It refuses uid 0, which there is the tenant user, and any other uid, which is a subordinate uid a container may run as. Without a user namespace it accepts only uid 0. If it cannot read its uid map, it applies the user namespace rule, never accepting uid 0. The host check (step 2) is the authority on ownership.
  - no `--project-mounts-host-file`: the runner must know the file's host path to keep sources clear of it
- **`member`:** anything but `did:nostr:` followed by 64 lower-case hex digits.
- **`source`:**
  - a path that is not absolute and normalised (`.`, `..`, `//` or a trailing `/`)
  - `/`, a single top-level directory, or a home directory itself (`/home/<name>`)
  - anything under `/proc`, `/sys`, `/dev`, `/run`, `/etc`, `/boot`, `/root`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt` or `/tmp`
  - any component that begins with `.` (`.ssh`, `.local/share/docker`, `.git`)
  - a path that is, lies under or contains a host path the runner is configured with: the lease bridge and its project bridge directory (which holds the runner bridge), the slot root, the egress socket, the memory, gateway, telemetry, sidecar and skill directories, the floor file, and the cache, credential and member skill roots
  - a path that is, lies under or contains the project mounts file or its directory: through a writable bind of either, a member could rewrite the list the next start reads. The runner compares the paths as text, because in its container it cannot resolve host links. The host check also compares them after resolving links, so if `/srv/stratum` is a link to `/data/stratum`, a source `/data/stratum` is refused there, not by the runner
  - a path that is, lies under or contains the tenant user's home. An `rw` source there (`~/bin`, or the home's parent, which holds `.bashrc`) would run code as the tenant user, who controls the tenant daemon and so every member's containers. The host check refuses it when given `--tenant-home`, after resolving links too, so a home `/home/alice` that links to `/data/alice` also protects `/data/alice`. The runner, which is not told the home, refuses it only when its daemon's data root is at the rootless default `<home>/.local/share/docker`. The other rules cover only part of this: a home under `/var` is refused anyway, but for a home under `/home` only the home itself is refused, not a directory inside it.
  - a path that is, lies under or contains the tenant daemon's data root, as the daemon reports it. The host check also refuses `/var/lib/docker`, `/var/lib/containerd` and any `data-root` in `/etc/docker/daemon.json`. A source there would expose every container's layers and volumes, other members' among them, and an `rw` one would let a member alter images the runner starts
- **`destination`:** the same path form, and any path that is, lies under or contains `/workspace`, `/tmp`, `/home/stratum`, `/cache`, `/run`, `/etc`, `/proc`, `/sys`, `/dev`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt`, `/boot` or `/root`. `/home/alice/proj` is accepted; `/home` is refused because it contains `/home/stratum`.
- **Across entries:**
  - more entries for one member than the file permits (16 by default)
  - two entries of one member with the same or nested destinations, or with the same source
  - a source that lies inside another entry's source, for any member. Otherwise, through a read-write outer mount, a member could swap a component of the inner path for a link and redirect the inner bind the next time it is made.
  - two members naming the same source when either entry is `rw`. A writable checkout shared by two members lets either plant a git hook or build script that runs in the other's workspace, with the other's slot, credentials and sockets. Two members may share a source read-only.

`mode` is `ro` or `rw`, nothing else.

Two limits of these rules:

- **One directory under two paths.** The rules compare sources as paths. A host bind mount (`/srv/a` bound again at `/srv/b`), or a second mount of the same filesystem, lets one directory be named by two sources that look unrelated. Neither the runner nor the host check can see this; resolving links does not resolve bind mounts. Two members could then share a writable directory despite the shared-source rule. Keep each source reachable under one path only (`findmnt` lists the bind mounts on the host).
- **What a source already holds.** Moving an entry from one member to another moves the directory, not a fresh copy. A source that was `rw` for member A and is later granted to member B, even `ro`, still holds whatever A left there: git hooks, `.git/config`, build scripts. Before re-granting it, review it as in [what `rw` gives the workspace](#what-rw-gives-the-workspace), or give B a fresh clone.

## How each entry is mounted

- One bind mount, `source` at `destination`, sent to the tenant daemon as `HostConfig.Mounts` with `ReadOnly` from the mode and `BindOptions` `{"Propagation": "private", "NonRecursive": true}`.
- **Read-only is the mount's own flag.** A write under a `ro` entry fails with a read-only file system error.
- **Non-recursive.** A filesystem mounted on the host beneath a source is not carried into the workspace. In a rootless daemon's user namespace, the kernel may refuse a non-recursive bind of a directory with a mount beneath it: the workspace create then fails with 502 `daemon_error`. Choose sources with no mounts beneath them; this is checked on the host run (PM24).
- **No `nosuid` or `nodev`.** The Engine API offers neither for a bind.
  - `no-new-privileges` and every capability dropped cover what `nosuid` would.
  - Nothing covers `nodev`. `nodev` guards against device nodes that already exist in the source, and the bind reuses the host filesystem, so a device node in a source can be opened from the workspace if its permissions allow (uid 65532 being unable to make one does not help). Keep device nodes out of sources: never mount a copied root filesystem or chroot. `find <source> -xdev \( -type b -o -type c \)` should print nothing.
- **Destinations are checked as text.** The daemon resolves a destination inside the image, following links there. The rules hold only while the workspace image has no symbolic link outside the reserved trees on a destination's path; Debian's `/bin`, `/sbin` and `/lib*` links are all reserved. A custom image that adds a top-level link (for instance `/srv -> /var/srv`) would let a destination under it land in a reserved tree. Check the image when changing it (PM31).
- **After the fixed mounts.** The checks above keep every destination clear of them.

## A changed file: what is removed, and when

When the runner starts with a changed file (an entry added, removed, its mode or destination changed), or with none where there was one:

- **At start, before it serves,** it force-removes every workspace worker of this node whose project binds differ from what the current file grants that worker's owner. A removed entry, or one narrowed from `rw` to `ro`, therefore ends when the runner is recreated, whether or not anyone attaches. Jobs and other nodes' containers are never touched. A worker that will not inspect is removed too, because its mounts cannot be shown to be granted.
- **If the daemon will not remove a stale worker,** even by force, the runner still starts and serves everyone else. It logs an error naming the worker. That worker may still be running with the access you revoked, so remove it yourself (`docker rm -f <name>` on the tenant daemon). Until it is gone, its member's ensure and attach are refused (409 `workspace_unavailable`, field `container`), and each one retries the removal.
- **This step refuses the start in two cases, file or no file:**
  - the daemon will not report its data root, which the runner needs to keep sources clear of it;
  - the daemon will not list the workspace workers at all, so the runner cannot tell whether any holds access you revoked. One listed container whose ID does not parse also fails the list (a known follow-up, FU3 in the contract).
- **At the next ensure** (the next attach from the web terminal or `stratum attach`), a worker whose bind mounts differ in any other way is replaced, never reused (the attach answer then carries `reused: false`, from alpha.24). This covers every mount, so changing any of the runner's workspace mount flags now recreates each workspace at its next attach. The start compares only project binds, because the fixed mounts depend on the slot, which a start does not check.
- **An attach** that reaches a running workspace with other mounts, without an ensure first, is refused (409 `workspace_unavailable`, field `mounts`), and the worker is force-removed (held as above if that fails). An ensure that replaces a worker removes it the same way, and holds its member if that fails.

Removing a worker ends its tmux sessions and its processes and empties `/tmp` and the home directory. `/workspace`, `/cache` and the project directories keep their contents.

## What the operator must do

1. **Write the file outside `/etc` and `/run`**, for instance `/srv/stratum/project-mounts.toml`. The rootless tenant daemon keeps private copies of both, made when it started, and cannot bind a file written there afterwards. Make it owned by root, mode `0644` (`chown root:root`, `chmod 0644`), in a directory that only root can write, as must be every directory above it.
   - **Not `0600`.** Under a rootless daemon the runner reads the file as the tenant user, which is not host root, so a `0600` file is unreadable to it and the runner refuses to start.
   - **What `0644` exposes.** The file holds no secret: member keys (`did:nostr:`, public keys), host paths, destinations and modes. Every account on the host can read it, so every local user can learn which member is granted which host directory, read-only or read-write. If that mapping is itself sensitive, `chown root:<the tenant user's primary group>` with `chmod 0640` should also be readable to the runner, which runs as uid and gid 0 in the tenant daemon's namespace, that is, as the tenant user and its group. The runner's own checks accept that mode. At `0.1.0-alpha.20` the runner started and read the file at mode `0640` (`root` with the tenant user's primary group) on a rootless host (PM31, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)).
2. **Check it on the host, as root,** giving it the runner's own path flags with the same values as the tenant env file: `--lease-bridge` and each `--workspace-*` path flag the runner gets (`--workspace-source`, `--workspace-egress-socket`, `--workspace-memory-dir`, `--workspace-gateway-dir`, `--workspace-telemetry-dir`, `--workspace-sidecar-dir`, `--workspace-skills-dir`, `--workspace-floor-file`, `--workspace-cache-root`, `--workspace-auth-root`, `--workspace-member-skills-root`). Also give `--tenant-home`: `STRATUM_TENANT_HOME` from the instance file, or, if that is unset, the sixth field of `getent passwd <tenant user>`:

   ```
   stratum-runner check-project-mounts --file /srv/stratum/project-mounts.toml \
     --lease-bridge <bridge-parent>/<project>/lease --workspace-source <slot root> ... \
     --tenant-home <tenant user's home>
   ```

   - The same code as the runner's keeps sources clear of those paths. It always protects the file, its directory and the host daemon's data root, whether or not the flags are given. Only the runner can protect the tenant daemon's own data root.
   - It also refuses a file not owned by root, a file with a directory above it that is not root's or is writable by group or others, and a source that does not exist, is not a directory, has a symlink in any component or is not its own canonical path.
   - The runner cannot make all these checks itself. In its container it cannot see the sources, and it can rule out only owners host root cannot show as.
   - Build the binary on the host with `cargo build --release -p stratum-runner`.
3. **Give the tenant user access to each source.**
   - The tenant daemon binds as the tenant user, so every ancestor directory of each source must be searchable (`x`) by that user.
   - Inside the workspace, processes run as uid 65532, which is the host's subordinate uid (subuid start + 65531, from `/etc/subuid`). That uid needs read access (`r` and `x` on directories) to each source, and write access for an `rw` entry.
   - The simplest grant is an ACL, which leaves the owner unchanged: `setfacl -R -m u:<mapped 65532>:rwX <source>` and `setfacl -R -d -m u:<mapped 65532>:rwX <source>`. Use `rX` for a read-only entry.
   - For `rw`, this grant covers `.git` too, and the nesting rules make a read-only `.git` under an `rw` checkout impossible. Read [what `rw` gives the workspace](#what-rw-gives-the-workspace) before granting it.
   - Files written from the workspace belong on the host to that subordinate uid.
4. **Add the override and two variables** to the tenant env file, then recreate the runner with the extra file:

   ```
   STRATUM_PROJECT_MOUNTS_FILE=/srv/stratum/project-mounts.toml
   STRATUM_PROJECT_MOUNTS_RUNNER_PATH=/run/project-mounts/project-mounts.toml
   ```

   The defaults file passes the first to the runner as `--project-mounts-host-file` as well; the runner needs the file's host path to keep sources clear of it.

   ```
   docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.workspace.yml \
     -f deploy/tenant-compose.defaults.yml -f deploy/tenant-compose.projects.yml \
     --env-file <tenant env file> up -d
   ```

   - With `stratum-instance`, append `tenant-compose.projects.yml` to `STRATUM_TENANT_OVERRIDES`.
   - The override binds only the file into the runner. The runner never mounts the project directories itself; it names them to the tenant daemon.
5. **Attach again.** The member's next attach recreates their workspace with the entries (see above).

To remove an entry or narrow it to `ro`, change it, check the file and recreate the runner. The member's worker is removed as the runner starts, before it serves; until the runner is recreated, the old worker keeps its access. To end access at once without a restart, remove the worker (`docker rm -f` it on the tenant daemon) or stop the member. To turn the feature off, leave both variables unset and recreate the runner: workers holding project mounts are removed at its start.

## Git in the workspace

- **Linked worktrees.**
  - A linked worktree's `.git` is a file naming `<repository>/.git/worktrees/<name>` by its host path, and the repository records the worktree's host path in turn.
  - Mount both the repository and each worktree, at their own paths (the default destination), read-write. Otherwise `git status` in the worktree fails.
  - The two are siblings (`/srv/projects/example` and `/srv/projects/example-feature`), never one inside the other, because nested sources are refused.
- **Never run `git worktree prune` in a workspace on a mounted repository.**
  - The workspace sees only its mounts. Every worktree of a mounted repository whose directory is not mounted (a host worktree elsewhere, another workspace's `/tmp`) has a record whose directory does not exist from inside, so `git worktree list` marks it `prunable` and `git worktree prune` deletes the record, though the worktree is alive on the host. Its branch, commits and files stay, but the worktree is cut off from the repository, and `git worktree repair` cannot restore a deleted record. To recover on the host, move the directory aside, run `git worktree add <path> <branch>` from the repository, and copy the old directory's uncommitted files back without its `.git` file (`rsync -a --exclude=.git <path>.old/ <path>/`).
  - Prune on the host, where the directories can be judged, and read `git worktree prune -n -v` first.
  - `git gc`, which also runs automatically, prunes such records too once their metadata is three months old (`gc.worktreePruneExpire`, default `3.months.ago`). Setting it to `never` stops that, but not an explicit `git worktree prune`, which ignores it (observed with git 2.39, 20 December 2026).
  - A worktree that must survive any prune can be locked on the host: `git worktree lock --reason "<why>" <path>`. A locked record is kept by both, and shows as `locked`, not `prunable`, in the workspace.
- **"Dubious ownership".**
  - Files owned on the host by the operator's uid show in the workspace as an unmapped uid (`nobody`), so git refuses to work in the repository.
  - Run `git config --global --add safe.directory /srv/projects/example` in the workspace.
  - The home directory is a tmpfs, so the setting is lost when the workspace is recreated: put it in a profile's projected settings, or repeat it.
  - Alternatively, give the checkout to the mapped 65532 on the host and grant the operator an ACL.

## What `rw` gives the workspace

**An `rw` entry lets code in the workspace run commands on the host as whoever later uses that checkout there.** That code may be a hostile member, or an AI agent following instructions planted in a repository or a web page. The routes include:

- `.git/config`: `core.fsmonitor` (run by a plain `git status`), `core.hooksPath`, `core.sshCommand`, `core.pager`, and diff and filter drivers
- `.git/hooks/*`
- a linked worktree's `.git` file, which can be pointed at another git directory on the host
- build scripts (`build.rs`, `Makefile`, `package.json` scripts), `.envrc`, `.vscode/tasks.json`
- symbolic links planted where host tools write, for instance `target -> ~/.bashrc`

Two details make this worse:

- The ACL grant in step 3 covers `.git`, and the nesting rules make a read-only `.git` under an `rw` checkout impossible.
- The repository stays owned by the operator, so git's "dubious ownership" check on the host does not fire.

So:

- Never use an `rw` checkout on the host from root, or from an account that holds other credentials.
- After the workspace has used it, review `.git/config` and `.git/hooks` before running git there, or work on the host only in a fresh clone.
- Prefer `ro` where the member only needs to read.

## Threats, in short

- **What a member can now do:**
  - read, and for `rw` entries write, the named directories
  - nothing beyond them: no other host path, no remount (no capabilities), no set-user-ID gain (`no-new-privileges`)
  - A member cannot add or widen an entry while the file, its directory and every directory above it are root's alone to write. No source may contain the file or its directory, and the host check refuses a writable ancestor. The runner itself cannot see the ancestors: run the host check.
- **What a hostile repository can now do.** Its contents run as the member, in the workspace, with the member's access. Through an `rw` entry, they can also run on the host as whoever next uses the checkout there ([above](#what-rw-gives-the-workspace)).
- **What a compromised controller can now do.** Entries are keyed by the owner an ensure names, checked against the slot marker. The controller is already trusted with slot assignment; it now reaches host directories as well as slot data.
- **What a mistaken entry can do.** Expose more of the host than meant, within the rules above. The rules refuse the system trees, dot-directories, home directories themselves, and the runner's own paths, but not, for instance, `/srv/backups`. The runner names each entry it loaded in its start log. Read it.
