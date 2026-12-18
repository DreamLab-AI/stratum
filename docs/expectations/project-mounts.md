# Project mounts expectations: host project directories in one member's workspace

Source decision: D17 in [ADR](../design/ADR.md), extending D05 and D15. Operator guide: [project mounts](../guides/project-mounts.md). Crate: [`stratum-runner`](../crates/stratum-runner.md).

## Status of this contract

Revision 5 (13 December 2026): `reused` is exposed from alpha.24 in the attach answer and by `stratum attach` on standard error, so PM31's `reused: true` can be read from the API; PM31 stays a host case. Its `reused` clause was then read on a host at alpha.24 (see PM31). Revision 4 (9 December 2026): after the third independent review, the host check resolves `--tenant-home` (PM30), PM36 is added, and two follow-ups are recorded under PM36. Revision 3 (9 December 2026): after the second independent review, PM25 and PM26 remove a stale worker by force and no longer refuse the start when one stays; PM31 gains a restart with an unchanged file; PM32 to PM35 are added. Revision 2 (9 December 2026): after the first independent review, PM10 no longer lets two members share a read-write source, PM20 names the protected paths the host check applies, and PM25 to PM31 are added. Revision 1 was written before the build. Cases marked **tests** are checked by `cargo test -p stratum-runner` (and, for PM21, `-p stratum-e2e`), each by a test whose name begins with the case number in lower case (`pm3_…`). Cases marked **host** need a run on a node with a real tenant daemon. They were run once at `0.1.0-alpha.20` ([record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)): PM22 to PM24 and PM31 passed except that PM31's `reused: true` was inferred, and PM14's control and PM20's host check were not run. D17 is accepted only after the host cases pass, so it stays open on that clause.

## What this delivers, and what it leaves out

A host operator names, in a file only they write, host directories to bind into one member's interactive workspace, at the path they have on the host unless another is given, read-only unless the entry says `rw`. The runner applies them when it creates that member's workspace and at no other time. `/workspace` stays the slot.

| Left out | Why, or where it goes |
|---|---|
| Setting project mounts from node policy, the admin API or a member request | Which host paths a workspace sees is a host decision. No store, controller or wire change. |
| A status field listing a workspace's project mounts | No existing surface reports a workspace's mounts (`POST /v1/workspaces/ensure` answers the container ID, the slot and `reused`; from alpha.24 the member's `POST /api/v1/sessions/attach` carries `reused` too). The member reads them in the workspace from `/proc/self/mountinfo` (`findmnt`). |
| `nosuid`, `nodev` on the bind | The Engine API takes neither for a bind. `no-new-privileges` and dropped capabilities cover what `nosuid` would. Nothing covers `nodev`: a device node already in a source can be opened from the workspace if its permissions allow. The operator keeps device nodes out of sources ([guide](../guides/project-mounts.md)). |
| Checking a source's filesystem facts at runner start under Compose | The runner, in its container, cannot see host paths. `stratum-runner check-project-mounts`, run on the host, checks them (PM20). |
| Mounts in jobs, scheduled jobs or application jobs | Never: a job is not the member at a terminal. |

## Terms

- **Project mounts file**: the TOML file the operator writes, read once by the runner at start.
- **Entry**: one `[[mount]]` table: `member`, `source`, optional `destination`, optional `mode`.
- **Fixed mounts**: the mounts every workspace worker gets from the runner's other flags (the slot, sockets, stores, floor file, member directories).

## Configuration

| # | Expectation | Checked by |
|---|---|---|
| PM1 | With no project mounts file (the flag empty), every workspace, job, wipe and check container is created as before, byte for byte. | tests |
| PM2 | A valid file is read once at start. Each entry needs `member` (`did:nostr:` and 64 lower-case hex digits) and `source`. `destination` defaults to `source`, `mode` to `ro`; the other value is `rw`. | tests |
| PM3 | The file is refused unless it is a regular file, not a symlink where the runner examines it directly, at most 64 KiB, UTF-8 and not writable by group or others. | tests |
| PM4 | An unknown key at the top or in an entry, a missing or unsupported `version`, a missing `member` or `source`, or a `mode` other than `ro` or `rw` is refused. | tests |
| PM5 | A `member` without the `did:nostr:` prefix, with upper-case hex, or of the wrong length is refused. | tests |
| PM6 | A `source` is refused unless it is absolute and normalised (no `.`, `..`, empty component or trailing `/`), has at least two components and is not a home directory itself (`/home/<name>`). It is refused if it lies under `/proc`, `/sys`, `/dev`, `/run`, `/etc`, `/boot`, `/root`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt` or `/tmp`, or has a component that begins with `.`. | tests |
| PM7 | A `source` is refused if it equals, lies under or contains any host path the runner is configured with: the lease bridge and its parent (the project's bridge directory, which holds the runner bridge), the slot root, the egress socket, the memory, gateway, telemetry, sidecar and skill directories, the floor file and the cache, credential and member skill roots. | tests |
| PM8 | A `destination` follows the same path form and is refused if it equals, lies under or contains `/workspace`, `/tmp`, `/home/stratum`, `/cache`, `/run`, `/etc`, `/proc`, `/sys`, `/dev`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt`, `/boot` or `/root`. Every fixed mount target the runner has lies under one of these (pinned by test). The comparison is textual: the daemon resolves a destination inside the image, so this holds only while the image has no symbolic link outside these trees on a destination's path (PM31). No workspace Dockerfile makes a link (pinned by test, revision 3); that is not sound, since a copied build context or base image may bring one, and PM31 checks the built image. | tests |
| PM9 | The per-member limit defaults to 16. An explicit `max_per_member` outside 1–32, an entry beyond the configured limit, two entries of one member with the same or nested destinations, or the same source twice for one member, is refused. | tests |
| PM10 | A source that lies strictly inside another entry's source, for any member, is refused. Two members may name the same source only when both entries are `ro` (PM27). | tests |
| PM11 | Any refusal stops the runner before it binds `runner.sock`, with a message naming the file, the entry's number, its member prefix and its source. The runner never runs with part of the file. | tests |

## What a workspace gets

| # | Expectation | Checked by |
|---|---|---|
| PM12 | A member's workspace worker gets each of that member's entries as one bind mount, `source` at `destination`, after the fixed mounts, read-only unless the entry says `rw`. | tests |
| PM13 | Each project bind is sent as `Type: bind` with `ReadOnly` from the mode and `BindOptions` `{"Propagation": "private", "NonRecursive": true}`. No other mount gains `BindOptions`. | tests |
| PM14 | Another member's workspace never gets an entry that is not its own, and a slot reassigned to a new member gives that member's workspace only the new member's entries. | tests |
| PM15 | No job container (a job of the same member on the same slot included) and no wipe or check container carries an entry's source or destination. | tests |

## Reattach

| # | Expectation | Checked by |
|---|---|---|
| PM16 | `POST /v1/workspaces/ensure` for a running workspace whose bind mounts equal the fixed and configured list reuses it (`reused: true`). The same holds through the real Docker client against `stratum-fake-docker`, whose inspect echo reads back as equal. | tests |
| PM17 | When the runner's configuration has changed since the workspace was made (an entry added, removed, its mode or its destination changed), ensure removes the running workspace and creates one with the current list (`reused: false`). It never reuses it. | tests |
| PM18 | Attaching a terminal to a workspace whose bind mounts differ from the current list is refused, 409 `workspace_unavailable` with `field` `mounts`, and no `exec` is made. | tests |
| PM19 | A daemon that reports a bind's propagation as its default `rprivate` reads the same as one that reports none, so a fixed mount never looks changed. | tests |

## Host check

| # | Expectation | Checked by |
|---|---|---|
| PM20 | `stratum-runner check-project-mounts --file <host path>`, run as root on the host, applies PM3 to PM10 and PM27. For PM7 it takes the runner's own path flags (the same flags, by the same names, read by the same code) and, whether or not they are given, protects the file and its directory, as given and as canonical paths (PM29), the host daemon's data root (PM30) and, when given `--tenant-home`, the tenant user's home (PM30). It also refuses a file not owned by root, a file with an ancestor directory not owned by root or writable by group or others, and a source that does not exist, is not a directory, has a symbolic link in any component or is not its own canonical path. It names the entry and exits non-zero. On success it prints each entry (member prefix, source, destination, mode) and exits 0. | tests |

## Deployment

| # | Expectation | Checked by |
|---|---|---|
| PM21 | `deploy/tenant-compose.defaults.yml` passes `--project-mounts-file` from a variable that is empty (off) when unset, and `--project-mounts-host-file` (PM29) from the file's host path variable, also empty when unset. `deploy/tenant-compose.projects.yml` adds one read-only bind of the file to the runner, from a variable with no default, and restates no command. | tests (`stratum-e2e`) |

## Revocation and trust of the file (revision 2)

| # | Expectation | Checked by |
|---|---|---|
| PM25 | At start, after reading the file and before it binds `runner.sock`, the runner lists this node's workspace workers (PM33) and force-removes each one whose project binds (those with the project bind options, `ReadOnly` and destination included) differ from what the current file gives the owner its labels name. A worker whose project binds match is left running, and a later ensure reuses it. A worker with no readable owner, or of a runner with no file, keeps no project bind. The removal is forced, so a kill that fails does not leave the worker in place. A worker that still stays is handled by PM32; it never refuses the start. | tests |
| PM26 | An attach refused for its mounts (PM18) also force-removes the worker, so a stale worker never outlives the first attach that finds it. One the daemon will not remove holds its owner (PM32). | tests |
| PM27 | Two entries of different members with the same source are refused when either is `rw`. | tests |
| PM28 | The runner refuses a file whose owner, as it sees it, may not be root. Without a user namespace (the identity uid map) only uid 0 is accepted. In a user namespace only the overflow uid is accepted (an unmapped owner, which host root is); uid 0 there is the tenant user, and any other uid is a subordinate uid a container may run as. A `/proc/self/uid_map` that cannot be read, or reads empty, is no evidence of the identity map and gets the user namespace rule, so it never accepts uid 0 (revision 3). This cannot tell host root from another unmapped host user: the host check (PM20) is the authority on ownership. | tests |
| PM29 | `--project-mounts-host-file` names the file's host path. It is required with `--project-mounts-file`, and no source may equal, lie under or contain the file or its directory. The runner compares that text as given: in its container it cannot resolve host links. The host check (PM20) also protects the file and its directory as their canonical paths, so a source naming the directory behind a link is refused there (revision 3). | tests |
| PM30 | No source may equal, lie under or contain the tenant daemon's data root as the daemon reports it (`DockerRootDir`); an empty or `/` answer is ignored. The host check also protects `/var/lib/docker`, `/var/lib/containerd` and any `data-root` in `/etc/docker/daemon.json`. No source may equal, lie under or contain the tenant user's home either (revision 3). The host check protects it when given `--tenant-home`, as given and as its canonical path (revision 4). The runner is not told the home, so it protects it only when the data root is at a rootless daemon's default place, `<home>/.local/share/docker`; this is a heuristic, and a moved data root leaves the runner protecting no home. | tests |

## Availability of the start sweep (revision 3)

| # | Expectation | Checked by |
|---|---|---|
| PM32 | A stale worker the daemon will not remove, even by force, does not refuse the start: refusing would not end the worker's access, and would take every other member's service with it. The runner logs an error naming the worker and serves. Until the worker is gone, its owner's ensure and attach first retry the removal and, while it stays, are refused 409 `workspace_unavailable` with `field` `container`, before any worker is created or exec made; every other member is served. A worker with no readable owner that will not be removed is logged as an error; no member can reach it through the runner. | tests |
| PM33 | The start sweep asks the daemon only for containers labelled with this node and the workspace role, and checks both labels again itself, so a job, a one-off or another node's container is never inspected or touched, even by a daemon that ignores the filter. | tests |
| PM34 | A container that will not inspect never refuses the start. A job that will not inspect is never asked about (PM33). A workspace worker that will not inspect cannot be shown to hold only what the file grants, so it is force-removed, and PM32 applies if that fails. | tests |
| PM35 | The start sweep refuses the start in one case only: the daemon will not answer the filtered list itself. The runner then cannot tell whether any worker holds a revoked grant. This holds with or without a file, because deleting the file is itself a revocation and the runner keeps no record of an earlier file. The refusal says that the workspace workers could not be listed, not that the daemon's info call failed. A deployment that has never had a file can therefore fail its start through the sweep only when its daemon answers the info call but not a container list. | tests |
| PM36 | An ensure that finds a worker it may not reuse (another identity, or other mounts) force-removes it before creating the new one. If the daemon will not remove it, the owner is held as in PM32: the ensure is refused 409 `workspace_unavailable` with `field` `container`, no worker is created, and the owner's next ensure or attach retries (revision 4). | tests |
| PM37 | A worker the ensure may reuse has the identity, the mounts, the image and the limits (memory, swap, process count, CPUs) the configuration gives now; one that differs in the image or a limit is force-removed and replaced as in PM36, which ends the member's tmux sessions once. A new worker's four cgroup limit files are read back after the start, as a job's are; a worker whose limits the daemon did not apply is force-removed and the ensure refused (`workspace_unavailable`, field `limits`). | Runner tests `a_workspace_worker_whose_limits_were_not_applied_is_removed_and_refused` and `a_workspace_worker_of_another_image_or_other_limits_is_replaced`. |

Known follow-ups, not fixed (third review):

- **FU1.** The sweep treats every failed inspect of a listed worker as unreadable (PM34), transient failures such as a timeout included. A flaky daemon at start can therefore force-remove a worker that is current; the member loses its sessions and processes, not its files. Treating only a malformed answer as unreadable, and any other failure as a failed list (PM35), would avoid that.
- **FU3.** One list summary whose container ID does not parse fails the whole list, and so refuses the start under PM35. Such a container cannot be acted on anyway; skipping it with a warning would avoid that.

## On a host

| # | Expectation | Checked by |
|---|---|---|
| PM22 | With a repository at `/srv/projects/example` (rw) and one of its linked worktrees at `/srv/projects/example-feature` (rw), both bound at their own paths: in the member's workspace, `git -C /srv/projects/example-feature status` works, an edit there shows on the host, and a build in the worktree writes its output. | host: passed at alpha.20, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance) |
| PM23 | After the workspace is recreated (runner restarted with an entry added, then attached again), the files written in PM22 are present at the same paths, and `/workspace` holds what it held. | host: passed at alpha.20, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance) |
| PM24 | In the workspace, writing under a `ro` entry fails with a read-only file system error; a filesystem mounted on the host under a source is not visible under its destination (non-recursive); `findmnt` lists each entry with its mode; and a job of the same member started after the workspace sees none of the entries. | host: passed at alpha.20 (workspace half and job half; `findmnt` output is recorded as an observation), [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance) |
| PM31 | Under the real tenant daemon: the runner accepts the file owned by root and refuses it owned by the tenant user and by the member's subordinate uid (PM28); it reads the file at `0644 root:root`, fails to read it at `0600 root:root`, and reads it at `0640 root:<the tenant user's primary group>` (the guide's narrower mode); no top-level entry of the workspace image is a symbolic link except those under a reserved destination (`/bin`, `/sbin`, `/lib*`), so no destination resolves through a link in the image into a reserved tree; the daemon's `DockerRootDir` is a host path (PM30); with the file unchanged, the runner is recreated and its start log reports no worker removed, and the member's next ensure answers `reused: true` (from alpha.24 read from the attach answer, `POST /api/v1/sessions/attach`, and shown by `stratum attach` on standard error; a client treats a missing field as unknown), so the rootless daemon echoes project binds as they were sent (PM25's negative control); and, after an entry is removed and the runner recreated, the member's worker is gone before anyone attaches (PM25). | host: passed at alpha.20 **except** that `reused: true` was inferred from the unchanged worker and not read from the API, [record](../evidence/step-4f/alpha20-host-run.md#alpha20-acceptance). The field is exposed from alpha.24, and the clause was read on a host at `0.1.0-alpha.24` through the client on a throwaway member's attach: `new`, `reused`, `new` after a drift in `/tmp`'s size (a new container), `reused` ([record](../evidence/step-4f/alpha24-host-run.md#alpha24-check1)); not read with a real member's worker. Tests of the carry-through: `ensure_answers_reused_false_true_and_false_after_a_drift_on_the_fake_engine` (runner against the fake engine), `sessions_attach_answers_reused_false_then_true_and_false_again_after_a_replacement` (controller) and `attach_says_on_standard_error_whether_the_worker_was_reused` (client) |
