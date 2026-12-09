# stratum-runner

The process that creates, verifies, stops and removes job containers on the tenant daemon, and its binary, `stratum-runner`. Unpublished (`publish = false`): it is built from this repository into the `runner` image and run by the tenant Compose project, never installed from crates.io. It is the only crate in the workspace that links `bollard`.

Step 3b-2 shipped in alpha.4. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) records the host checks. The test suite also exercises the runner against `stratum-fake-docker` and its in-process fake backend.

Diagrams: [NODE-06, the runner and the fake engine](../diagrams/node/06-runner.md) · [Step 3b-2 end to end](../diagrams/flows/07-step3b2-system.md) · [the Step 3b-2 deployment](../diagrams/deploy/02-step3b2-deployment.md)

## What it is for

The tenant daemon is a second, rootless Docker daemon run by a Unix user that owns nothing of the node's. The runner is the only process that talks to it. It serves one Unix socket, `runner.sock`, to the controller, and on it a fixed set of calls. The controller supplies the facts of a job (lease, owner, generation, installation, image ID, limits, environment, `not_after`); the runner builds every container itself from a profile fixed in its code, so nothing in a request can change how a container is confined.

Before a job's signing window is opened, the runner reads the limits the kernel applied to the started container's cgroup and kills the container if any differs from the request.

## Command

| Command | Flags | What it does |
|---|---|---|
| `stratum-runner serve` | `--socket <path>` (default `/run/runner/runner.sock`); `--docker-socket <path>` (default `/var/run/docker.sock`); `--node <did:nostr>` (required); `--lease-bridge <host path>` (required, named to the daemon for each job's mount, not mounted by the runner); `--cgroup-root <dir>` (default `/run/cgroup-tenant`); `--max-cpus <n>` (whole CPUs, default 4); `--max-memory-bytes <n>` (default 4 GiB); `--max-pids <n>` (default 512); `--max-tmp-bytes <n>` (default 1 GiB) | Refuses to start on a zero ceiling, a missing cgroup root, or a daemon with `live-restore` on, a cgroup version other than 2, a driver other than `systemd` or no seccomp. Then draws a boot identifier, binds the socket (a stale socket is replaced, any other file refused), sets it to mode 0660 and serves until SIGTERM or SIGINT. |
| `stratum-runner normalise-profile` | none | Reads a `docker inspect` document on standard input and prints the normalised profile the runner compares containers by. A test and evidence aid. |
| `stratum-runner check-project-mounts` | `--file <host path>`, the runner's `--lease-bridge` and `--workspace-*` path flags, and `--tenant-home` | Run as root on the host: checks a project mounts file as the runner does at start, against the runner's own paths (the same flags, through the same code), the file and its directory, and the host daemon's data root. It also checks that the file is root's, that every directory above it is root's alone to write, and that each source exists, is a directory, has no symlink component and is canonical. Prints each entry; exits non-zero naming the first fault. |

## Workspace floor file

`--workspace-floor-file <host path>` (Compose variable `STRATUM_WORKSPACE_FLOOR_FILE`, empty means off) names one file that the runner bind-mounts read-only into every `workspace/1` container at `/etc/claude-code/CLAUDE.md` (Claude Code's managed-policy path, loaded by every session and subagent) and `/etc/stratum/floor.md` (a harness-neutral path). A job container never gets it. This is tier 1 of D15.

The runner refuses to start when the path is not absolute, or the file is missing, is not a regular file, is a symlink, is empty, is over 64 KiB, or is writable by group or others. It never reads the content into a log or an error. Nothing else about the container changes: read-only root, `no-new-privileges`, dropped capabilities and network `none` stay as they are. A member cannot alter or unmount the file because the mount is read-only and the workspace user is 65532 without capabilities. `--workspace-floor-check-path <path>` names where the runner itself sees the file when it runs in a container (the override `deploy/tenant-compose.floor.yml` binds it at `/run/floor/floor.md`, and `STRATUM_WORKSPACE_FLOOR_CHECK_PATH` carries that path); the checks run there while the mount source stays the host path, and errors name both. It is ignored when the floor file is empty. Through a bind mount the runner sees a symlink's target, so the symlink refusal holds only when the runner examines the host path directly; under Compose the operator's root-owned mode 0644 file is what guards it, and the size, emptiness, regular-file and mode checks still hold. The check runs once at start, so a file changed to something unsafe afterwards is not noticed until the next start. The floor file carries only the text. Recording a `DECLINED:` report is the work of [`stratum-floor`](stratum-floor.md), a hook the workhorse profile projects for Claude Code; it is built and not yet run on a host.

### Model gateway socket

`--workspace-gateway-dir <host path>` (Compose variable `STRATUM_WORKSPACE_GATEWAY_DIR`, empty means off) names the `socket_dir` of [`stratum-gateway`](stratum-gateway.md), which holds one directory per member, `<dir>/<owner hex>/gateway.sock`. The runner bind-mounts the owner's own directory, read-only, at `/run/gateway` in that owner's workspace worker (a socket on a read-only mount can still be connected to on Linux, and a workspace has no reason to replace its socket); it mounts the directory rather than the socket so that a gateway restart, which makes the socket again, stays visible. Nothing else about the worker changes, and no variable is set. A job never gets the mount: the socket is the member's identity to the gateway, and a job is not the member. The runner does not mount or open the directory itself; it only names the path to the tenant daemon, as with the per-member memory directory. Built and not yet run on a host ([contract](../expectations/step-4c-gateway.md), G4 and G31).

## Member skill store

`--workspace-member-skills-root <host path>` (Compose variable `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT`, empty means off) names a host directory holding one directory per slot, `<root>/<slot>`. The runner bind-mounts that slot's directory read-write into the slot's `workspace/1` container at `/var/lib/stratum-skills-member` and sets `STRATUM_SKILLS_MEMBER_STORE` to that path in the container's environment, so `stratum-skills add`, `remove`, `serve`, `check` and `project` there use it as the [member store](stratum-skills.md#skills-added-at-run-time). A job container never gets the mount or the variable, and the path is outside `/workspace`, so a job granted the slot does not see it. With the option off the worker is created exactly as before, with no environment.

The directories follow the cache and credential roots: root makes `<root>/<slot>` in advance for every slot, owned by the tenant-mapped 65532 and mode 0700. The runner does not create or examine them, and refuses only a path that is not absolute or contains `..`. A worker mounts the directory of its own slot and no other, and a slot has one owner, so one member's store is never mounted into another member's workspace.

What it does not do:

- **No size limit.** The cache and credential roots have no quota mechanism to reuse, and this adds none. The store is member-writable and persistent, bounded only by the host filesystem the root is on (`stratum-skills add` refuses a single file over 64 MiB, but a member can write the directory directly). An operator who needs a bound puts the root on a filesystem of its own.
- **No mount options.** The Engine's bind mounts take no `nosuid`, `nodev` or `noexec`, so none is set. The worker's hardening is unchanged and covers the first two: with `no-new-privileges` a set-user-ID file gains nothing, and user 65532 with every capability dropped cannot make a device node. `noexec` would be wrong here, because a skill may carry scripts that a harness runs from the store.
- **No wipe on its own.** The store is emptied when its slot is wiped ([below](#member-directories-and-a-wipe)), and at no other time: a member who leaves keeps it until the administrator wipes the slot.

A running worker keeps its environment until it is recreated; since D17, a worker whose bind mounts no longer match the runner's flags is recreated by the next ensure ([below](#project-mounts)). This has not had a host run.

## Project mounts

`--project-mounts-file <path as the runner sees it>` (Compose variable `STRATUM_PROJECT_MOUNTS_RUNNER_PATH`, empty means off; `deploy/tenant-compose.projects.yml` binds the host file named by `STRATUM_PROJECT_MOUNTS_FILE` read-only at `/run/project-mounts/project-mounts.toml`) names the operator's project mounts file (D17; [operator guide](../project-mounts.md), [contract](../expectations/project-mounts.md)). `--project-mounts-host-file <host path>` (Compose variable `STRATUM_PROJECT_MOUNTS_FILE`) is required with it: no source may equal, lie under or contain the file or its directory. Each `[[mount]]` binds one host directory into one named member's workspace worker: `source` at `destination` (default: the source), read-only unless `mode = "rw"`, sent with `BindOptions` `{"Propagation": "private", "NonRecursive": true}` after every fixed mount. A job, a wipe or check container and another member's workspace never get it; the entries follow the member the ensure names, not the slot.

The runner reads the file once at start, and any fault stops it before the socket is bound, with a message naming the file, the entry, its member and its source. It refuses: a file that is not a regular file of at most 64 KiB, is writable by group or others, is not UTF-8 or has an unknown key or another `version`; a malformed member; a source that is not absolute and normalised, is `/`, a single top-level directory or a home directory itself, lies under a host system tree (`/proc /sys /dev /run /etc /boot /root /usr /bin /sbin /lib* /var /opt /tmp`), has a component beginning with `.`, or is, lies under or contains one of the runner's own host paths (the lease bridge and its parent, the slot root, every workspace socket and directory, the floor file, the member directory roots); a destination that is, lies under or contains `/workspace`, `/tmp`, `/home/stratum`, `/cache` or an image system directory (every fixed mount target lies under one, pinned by test); more than 16 entries for a member; a member's duplicate or nested destinations or repeated source; a source nested in another entry's source, for any member.

Two members may share a source only when both entries are `ro`. The runner refuses a file whose owner, as it sees it, cannot be host root: the overflow uid in a user namespace, uid 0 without one. It keeps sources clear of the tenant daemon's data root (`DockerRootDir`) and, when that root is at the rootless default `<home>/.local/share/docker`, of the tenant user's home (a heuristic; the host check's `--tenant-home` is the reliable route). At start, before serving, it asks the daemon for this node's workspace workers only and force-removes each one whose project binds differ from what the current file grants that worker's owner, or which will not inspect. One that stays does not stop the start: it is logged as an error, and its owner alone is refused ensure and attach (409 `workspace_unavailable`, `field` `container`) until a retry removes it. The start is refused only if the daemon will not list the workers. The runner cannot see host paths, so whether a source exists, is a directory, has no symlink component and is canonical, and whether the file is root's, is checked by `stratum-runner check-project-mounts --file <host path>`, which root runs on the host. Ensure compares a running worker's `HostConfig.Mounts` with the current spec (the daemon's default propagation `rprivate` reads as none) and replaces a worker whose mounts differ instead of reusing it; attach refuses one, 409 `workspace_unavailable` with `field` `mounts`, and removes it. This applies to every mount, so a change to any workspace mount flag now recreates each workspace at its next attach. The Engine API has no `nosuid` or `nodev` for a bind. `no-new-privileges` and dropped capabilities cover `nosuid`. Nothing covers `nodev`, so a device node already in a source opens from the workspace if its permissions allow. An `rw` entry lets workspace code run on the host as whoever next uses the checkout there ([guide](../project-mounts.md#what-rw-gives-the-workspace)). No route reports a workspace's mounts; a member reads them in `/proc/self/mountinfo`. Built and not yet run on a host.

## Member directories and a wipe

Three optional flags each name a host directory that holds one directory per slot, `<root>/<slot>`, kept outside the slot's own filesystem: `--workspace-auth-root` (harness credentials and the slot's `env` file), `--workspace-cache-root` (package and build caches) and `--workspace-member-skills-root` (the member skill store above). A slot's worker mounts its own slot's directory under each. They are the slot's member's data as much as the slot is, so they go when the slot is wiped and a slot is not handed on with anything in them.

- **A wipe empties them.** When `POST /v1/slots/{slot}/wipe` is authorised, the wipe container is given that slot's directory under each configured root, read-write, at `/run/stratum-wipe/member/auth`, `/run/stratum-wipe/member/cache` and `/run/stratum-wipe/member/member-skills`, and its command names them (`wipe-slot --member-dirs auth,cache,member-skills`). `wipe-slot` empties each by the walk it empties the slot with, under the same rules: the directory must belong to user 65532; a link in it is removed and never followed; nothing on another mount is touched; it stops at the first entry it cannot remove and names it. The directory itself stays, for the slot's next member, with mode 0700 and nothing its previous member could have set on its inode (extended attributes, ACLs, inode flags).
- **The slot is freed only when every one is empty.** The wipe's report gains `directories`, one result for each directory named. The runner deletes the slot's marker only when the slot and each directory it gave the container are reported `emptied`. A directory that is blocked makes the wipe 409 `workspace_wipe_incomplete`, as a blocked slot does, with the entry named under the directory's path in the worker (`/cache/a/b`, `/workspace/.stratum-auth/env`, `/var/lib/stratum-skills-member/x`); a report that does not speak of every directory, or speaks of one that was not given, is 500 `wipe_failed`. In each case the slot keeps its marker and is not reserved or mounted. The answer's `entries_removed` counts the slot's entries and the directories' together.
- **A reserve checks them.** The check container of a reserve is given the same directories read-only and counts each. An unmarked slot is reserved only if each is empty, has mode 0700 and carries nothing on its inode; otherwise the reserve is 409 `workspace_mismatch` with `field` `not_empty`, which quarantines the slot until it is wiped. So a slot that was freed before the runner emptied these directories, and still holds a previous member's files in one, is not handed on. The check that compares the daemon's view before a job mounts a slot concerns the slot alone and is given none of them.
- **With none configured nothing changes.** The wipe and check containers' create bodies and reports are the ones of before, byte for byte (pinned by test).

What an operator needs to know:

- **Every slot's directory must exist.** As root, make `<root>/<slot>` for every slot under each configured root, owned by the tenant-mapped 65532 and mode 0700, and do not remove one when a member leaves. The tenant daemon refuses a container whose bind source is missing, so with a directory missing the slot's wipe and its reserve fail (502 `daemon_error`, and the runner's log says a member directory may be missing) until it is made. A directory owned by another user is blocked at its root (`not_owned`).
- **The `env` file goes too.** Credentials an operator put in `<auth-root>/<slot>/env` for one member are deleted with the rest of the directory. Write the next member's after the wipe.
- **The runner mounts none of these.** It names their host paths to the tenant daemon, as it does for the worker, and has no view of its own to compare with: unlike the slot, it cannot check that the daemon bound the filesystem it expected. What holds is that the path given to the wipe is formed by the code that forms the worker's (`WorkspaceExtras::member_dirs`), so the directories emptied are the directories the worker mounted. No mount is added to the runner's own container.
- **No background wipe.** Nothing empties these directories except an authorised wipe of their slot.

This has not had a host run: it is covered by the runner's tests on temporary directories and the in-process stand-in daemon, not yet against a real tenant daemon.

## Routes on `runner.sock`

| Route | Answer | Refusals |
|---|---|---|
| `GET /v1/info` | boot, node, daemon facts, image IDs, `slots` (always empty) | 503 `daemon_unavailable`, 502 `daemon_error` |
| `GET /v1/images/{image_id}` | `image_id`, `volumes` | 400 on a malformed ID; 404 `image_absent` |
| `POST /v1/containers` | name, ID, state, `limits_verified` | 400 naming the member; 409 `create_expired`, `image_absent`, `image_has_volumes`, `container_identity_conflict`; 503, 502 |
| `GET /v1/containers[?owner=<hex>]` | every container carrying this node's label, or one owner's | 400 on any other query |
| `POST /v1/containers/{lease}/stop` | state and exit code | 404 for an unknown lease; 503, 502 |
| `DELETE /v1/containers/{lease}` | `{}` (also when already gone) | 409 for a running container |
| `POST /v1/owners/{pk}/stop` | the owner's containers left afterwards | any failed stop fails the call |

Any other path is 404; a wrong method on a known path is 405 with the code `bad_request`. Every refusal is the Step 1 error shape built from static strings.

The library exposes the pieces the binary is made of: `RuntimeBackend` (the only way the runner reaches a daemon) with `DockerBackend` and, behind the `fake` feature, `FakeBackend`; `build_spec`, `expected` and `normalise` for the fixed profile; `CgroupReader` and `FsCgroupReader`; `parse_create`, `validate` and `Ceilings`; `Runner`, `RunnerConfig`, `check_daemon`; `router`, `bind_socket`, `serve`; constants `SOCKET_MODE`, `JOB_USER`, `LEASE_DIR_TARGET`, `TMP_TARGET`, `STOP_GRACE`, `MAX_CREATE_BYTES`. The wire types and the controller's client are in `stratum-work-wire`.

## Invariants it holds

- **The profile is fixed.** User `65532:65532`; read-only root; every capability dropped; `no-new-privileges`; network `none`; private IPC, PID and cgroup namespaces; one read-only bind of the lease's own directory at `/run/stratum`; a `noexec,nosuid,nodev` tmpfs at `/tmp` sized `tmp_bytes`; memory with swap equal to memory; `NanoCpus` from millicpus; a pids limit; logging `none`; restart `no`. Mounts are sent as `HostConfig.Mounts`, never `Binds`, and `StorageOpt` is never set.
- **Only this node's containers.** The runner acts only on a container whose `org.stratum.node` label is its node DID, and lists only by that label. A container is named `stratum-<first 16 hex of the node key>-<lease>`.
- **A create is checked before anything is begun.** The body is at most 64 KiB, parsed strictly with unknown members refused, and zeroised before the create runs; an environment name outside the fixed list, a zero limit, a limit above a ceiling, `tmp_bytes` at or above `memory_bytes` is 400. A create received past its `not_after` (`CLOCK_MONOTONIC`) is 409 `create_expired` with nothing begun.
- **Calls for one owner run in arrival order.** Create, stop, stop-owner, delete and a list for that owner take one first-in-first-out lock; a create is registered before it waits, so a list never misses a container being made; a list of the whole node waits for every owner.
- **Limits are verified, or the container is killed.** After start the runner reads `cpu.max`, `memory.max`, `memory.swap.max` (expected `0`) and `pids.max` from the container's own scope; any mismatch or unreadable file kills the container before the answer, so `limits_verified: false` means it is already stopped. A failed kill is returned as an error, never as a stopped container.
- **Daemon trouble is an unknown outcome.** An unreachable daemon is 503 `daemon_unavailable`; a refusal or an unreadable answer is 502 `daemon_error`. The controller never takes either as evidence that a container is stopped.
- **The lease secret leaves only in the container's environment.** It is never logged; the environment's debug form prints names only.

## What it deliberately does not do

- No network, no published port and no signing. It holds no key.
- It does not decide concurrency or check the node's configured ceilings; it refuses only what exceeds its own flags. The controller counts concurrent jobs.
- It does not restart itself with its daemon; the tenant Compose project's `restart: unless-stopped` does.
- The host installer provisions the ext4 slots. The runner checks the mount and ownership marker before attaching a slot to a job and runs the wipe container when authorised.

## Known limits

- Resuming an existing `created` container returns a start failure without removing it; an existing container that has already exited is answered `limits_verified: false` with no cgroup read.
- Stop-owner leaves exited containers in its `remaining` list and does not remove them; one failed stop does not cancel the others.
- The time between start and the limit check is the unverified interval the contract accepts.
- Its ceilings are its own flags, set from environment defaults in the tenant Compose file, not read from the node's `limits.job_max_*`; the two can drift.
