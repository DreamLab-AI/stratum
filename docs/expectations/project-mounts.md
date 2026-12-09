# Project mounts expectations: host project directories in one member's workspace

Source decision: D17 in [ADR](../design/ADR.md), extending D05 and D15. Operator guide: [project mounts](../project-mounts.md). Crate: [`stratum-runner`](../crates/stratum-runner.md).

## Status of this contract

Revision 1 (9 December 2026), written before the build. Cases marked **tests** are checked by `cargo test -p stratum-runner` (and, for PM21, `-p stratum-e2e`), each by a test whose name begins with the case number in lower case (`pm3_…`). Cases marked **host** need a run on a node with a real tenant daemon and are not yet run. D17 is accepted only after the host cases pass.

## What this delivers, and what it leaves out

A host operator names, in a file only they write, host directories to bind into one member's interactive workspace, at the path they have on the host unless another is given, read-only unless the entry says `rw`. The runner applies them when it creates that member's workspace and at no other time. `/workspace` stays the slot.

| Left out | Why, or where it goes |
|---|---|
| Setting project mounts from node policy, the admin API or a member request | Which host paths a workspace sees is a host decision. No store, controller or wire change. |
| A status field listing a workspace's project mounts | No existing surface reports a workspace's mounts (`POST /v1/workspaces/ensure` answers the container ID, the slot and `reused`). The member reads them in the workspace from `/proc/self/mountinfo` (`findmnt`). |
| `nosuid`, `nodev` on the bind | The Engine API takes neither for a bind. The workspace's `no-new-privileges`, dropped capabilities and uid 65532 cover what they would. |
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
| PM8 | A `destination` follows the same path form and is refused if it equals, lies under or contains `/workspace`, `/tmp`, `/home/stratum`, `/cache`, `/run`, `/etc`, `/proc`, `/sys`, `/dev`, `/usr`, `/bin`, `/sbin`, `/lib*`, `/var`, `/opt`, `/boot` or `/root`. Every fixed mount target the runner has lies under one of these (pinned by test). | tests |
| PM9 | More than 16 entries for one member, two entries of one member with the same or nested destinations, or the same source twice for one member, is refused. | tests |
| PM10 | A source that lies strictly inside another entry's source, for any member, is refused. Two members may name the same source. | tests |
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
| PM20 | `stratum-runner check-project-mounts --file <host path>`, run as root on the host, applies PM3 to PM6 and PM8 to PM10 (PM7 needs the runner's own flags, so only the runner applies it). It also refuses a file not owned by root, and a source that does not exist, is not a directory, has a symbolic link in any component or is not its own canonical path. It names the entry and exits non-zero. On success it prints each entry (member prefix, source, destination, mode) and exits 0. | tests |

## Deployment

| # | Expectation | Checked by |
|---|---|---|
| PM21 | `deploy/tenant-compose.defaults.yml` passes `--project-mounts-file` from a variable that is empty (off) when unset. `deploy/tenant-compose.projects.yml` adds one read-only bind of the file to the runner, from a variable with no default, and restates no command. | tests (`stratum-e2e`) |

## On a host

| # | Expectation | Checked by |
|---|---|---|
| PM22 | With a repository at `/srv/projects/example` (rw) and one of its linked worktrees at `/srv/projects/example-feature` (rw), both bound at their own paths: in the member's workspace, `git -C /srv/projects/example-feature status` works, an edit there shows on the host, and a build in the worktree writes its output. | host |
| PM23 | After the workspace is recreated (runner restarted with an entry added, then attached again), the files written in PM22 are present at the same paths, and `/workspace` holds what it held. | host |
| PM24 | In the workspace, writing under a `ro` entry fails with a read-only file system error; a filesystem mounted on the host under a source is not visible under its destination (non-recursive); `findmnt` lists each entry with its mode; and a job of the same member started after the workspace sees none of the entries. | host |
