# Step 3b-3 code review: security (wipe, slots, one-off containers)

Reviewer: independent security review, read-only. Scope: `git diff 99714cf..8e8f415`, limited to
`crates/stratum-runner/src/wipe/**`, `crates/stratum-runner/src/slots/**`, the slot parts of
`service.rs`, `profile.rs`, `validate.rs`, `docker.rs`, `backend.rs` and `cli.rs`, and
`crates/stratum-fake-docker/**` only where a test double could hide a real defect. I checked these
against `docs/evidence/step-3/step-3b3-plan.md` §2, §3.5, §5 and §11 (A1 to A4) and
`docs/expectations/step-3b.md` ("Workspace slot", "Workspace storage", E3b.28 and E3b.29).
I did not edit any code or run any test. Docker and the host were not used.

## Summary

| # | Severity | Where | One line |
|---|---|---|---|
| M1 | **Medium** | `wipe/walk.rs:609`, `:666` | A deep directory chain left by a hostile previous owner makes every wipe run out of memory before it deletes anything, so the slot can never be freed |
| L1 | Low (borderline medium) | `wipe/walk.rs:738-750`, `wipe/check.rs:39-59` | The slot root's own inode (user xattrs, POSIX access and default ACLs, owner-settable inode flags) survives a wipe that reports `emptied`, and a check that reports `entries: 0` |
| L2 | Low | `slots/ops.rs:316-352`, `:434` | The daemon's view of a slot is compared with the runner's only at reserve, never when a job mounts the slot |
| L3 | Low | `wipe/mod.rs:176-185`, `slots/ops.rs:575-586` | A wipe report does not name the filesystem it emptied, so the marker is deleted without proof that the daemon bound the slot the runner checked |
| L4 | Low (availability) | `wipe/walk.rs:252-266`, `:616` | Every batch re-lists from offset 0. ext4 never shrinks a directory, so emptying a very wide directory costs roughly quadratic time |
| L5 | Low | `profile.rs` (`oneoff_spec`, first `BindMount`) | The check container mounts the slot read-write, though `check-slot` only reads |
| I1 | Info | `wipe/walk.rs:271-289` | `render` passes control characters, ESC and bidi overrides from tenant file names through to the API. The CLI sanitises them; other consumers might not |
| I2 | Info | `wipe/walk.rs:77`, `:498` | Files that e2fsck recovers into the host-owned `lost+found` survive a wipe and are not counted |

I found nothing critical or high. The trust boundaries the brief names hold:

- **Links.** The walk never follows a link.
- **Mounts.** It never crosses a mount, and refuses to work at all when the kernel gives no mount ID.
- **Permission repair.** It repairs permissions only through a verified descriptor.
- **Report file.** The runner can only read a report file that the current run's container could write.
- **Markers.** A marker cannot be forged or lost into "free".
- **Slot handover.** A slot reaches a job only when its marker names that job's owner and generation.

The medium finding is about availability, not confidentiality. A hostile previous owner can make a slot permanently unwipeable. The wipe fails closed: the marker stays and the slot is never handed on.

---

## Findings

### M1 (Medium): a deep chain exhausts the wipe's memory, so the slot can never be wiped

**Where.** `crates/stratum-runner/src/wipe/walk.rs:609` (`let mut levels: Vec<Level>`) and `:666` (`levels.push(...)`). `Level` (`:445-452`) is `(u64, u64)` + `usize` + `bool`, which is 32 bytes after padding.

**Who can reach it.** Any tenant whose job had a writable slot, that is, the "hostile previous owner" in the threat model.

**Path.**

1. The job builds a single chain of nested directories with relative `mkdirat`. ext4 imposes no depth limit, and `PATH_MAX` limits only strings, never relative walks.
2. Each level costs one inode and one 4 KiB block.
3. The walk descends before it deletes anything. A non-empty directory is opened and entered at once (`examine` → `Entry::Directory`, `:657-660`), and removal happens only on the way back up (`:618-633`). So the walk reaches its greatest depth before its first deletion.
4. `levels` grows to 32 bytes × depth, plus whatever Vec growth costs.
5. At roughly 4 to 8 million levels, the 256 MiB container limit (`profile.rs`, `ONEOFF_MEMORY_BYTES`, no swap) is exceeded and the kernel OOM-kills `wipe-slot`.
6. The container exits 137, `OneOff::report()` (`slots/ops.rs:154-162`) yields `None`, and the runner answers `wipe_failed`.
7. The rerun starts from the same unchanged tree and dies at the same depth. The slot keeps its marker with `wipe_begun_at` set and can only be recovered by reformatting it on the host.

**Reachability by slot size.** The default `mke2fs` `inode_ratio` is 16384, so a slot has about one inode per 16 KiB.

- 4 million levels need about a 64 GiB slot.
- 8 million levels need about a 128 GiB slot.
- The block cost (16 to 32 GiB) fits inside those sizes.
- `--usable-size` may be up to 16 TiB (`deploy/host/stratum-host.sh:204`).
- Small slots (the 1 GiB examples, about 65 000 inodes) are not affected.

**Why the tests miss it.**

- The plan's depth test (§5.4) is a 10 000-deep chain that counts descriptors, not memory.
- The fake engine runs `wipe-slot` as a host process with no memory limit (`stratum-fake-docker/src/engine.rs`, `BindSources::args`, process spawn).
- So no test runs the walk under the 256 MiB limit it ships with.

**Smallest sound fix.** Either of these bounds memory and still makes progress:

- **(a) Hoist past a depth cap.**
  - Cap `levels` at a fixed depth, for example 65 536 (2 MiB).
  - On reaching the cap, `renameat` the directory about to be entered (parent descriptor plus name) to a fresh name in the slot root, through `root`'s descriptor. A rename is on the same filesystem and mount, needs no new permission (it is ours and already repaired to `rwx`), and is one system call, so it stays safe to rerun.
  - Then continue from the root. The deep tail becomes a root-level entry, and each cycle removes at least one level.
  - Add a test with a chain deeper than the cap under `prlimit --as` or a cgroup.
- **(b) Climb without the stack.**
  - Drop the per-level ids, keeping only a depth counter.
  - Check `..` on the climb only for "a directory on the root's mount", and against `root.id()` when the counter reaches 1.
  - This is weaker against a concurrent renamer. The runner's in-use refusal already excludes any concurrent writer, and a rename cannot leave the filesystem, so the walk still cannot leave the slot.

(a) is preferable because it keeps the existing climb check.

### L1 (Low, borderline medium): the slot root's own inode carries data past a wipe

**Where.** `finish` (`wipe/walk.rs:738-750`) only `fchmod`s the root to 0700 and `syncfs`es. `count` (`wipe/check.rs:39-59`) counts only directory entries. Nothing in `crates/stratum-runner/src/wipe` touches xattrs (`grep xattr` finds nothing). The slots are mounted with `loop,nodev,nosuid,noexec` (`stratum-host.sh:1193`, `:1224`), which leaves ext4's defaults `user_xattr,acl` on.

**Path.**

1. The previous owner owns `/workspace` (the slot root), so they can set `user.*` extended attributes on it. ext4 holds about 4 KiB per inode in its external xattr block, plus a little more in the inode itself.
2. They can also set a POSIX default ACL and access ACL on it, and owner-settable inode flags such as `chattr +S`, `+D`, `+A`, `+d` or `+j`.
3. The wipe deletes every entry under the root but never this inode's metadata. `fchmod` rewrites the ACL mask but not the named or default entries.
4. The check reports `entries: 0`, so the reserve accepts the slot and the next owner mounts a root that still carries the previous owner's xattrs, ACLs and flags.

**Impact.**

- This is a small but definite path by which a slot is called `free` while data remains: the exact class the brief lists.
- If the previous owner's tooling stores metadata in `user.*` xattrs, it leaks by accident.
- A previous owner can also leave data for the next owner deliberately (a covert channel between tenants).
- A default ACL silently changes the modes of files the next owner creates in the root. All jobs run as 65532, so it widens no access today, but it is surprising and not under the next owner's control.
- A `+S`/`+D` flag degrades the next owner's performance.

**Smallest sound fix.**

- In `finish`, before `syncfs`, use `flistxattr`/`fremovexattr` on the root descriptor to remove every `user.*` and `system.posix_acl_*` name. Clear the user-settable flags with `FS_IOC_GETFLAGS`/`FS_IOC_SETFLAGS` (rustix `ioctl_getflags`/`ioctl_setflags`), keeping only flags the kernel sets.
- If an xattr or flag cannot be cleared, report blocked `.` with a new reason; never report `emptied` in that case.
- Make `check-slot` report an xattr-name count for the root (`flistxattr` on the `O_PATH` handle via `/proc/self/fd`, or on the `O_RDONLY` descriptor it already opens), and have the reserve require zero. That keeps the reserve as the backstop.
- Alternatively, mount slots with `nouser_xattr,noacl`. That is a host-script change; `findmnt` checks it already exist at `:754`.

### L2 (Low): the daemon's view is compared with the runner's only at reserve

**Where.** `daemon_view_agrees` is called only in `reserve_unmarked` (`slots/ops.rs:434`). `workspace_for` (`:316-352`) checks the marker and the runner's own `FsSlotProbe` view, then hands the daemon `<workspace source>/<slot>` to resolve.

**Path.** After a reservation, the host remounts slots or changes the mount namespace the tenant daemon resolves binds in, for example a remount that propagates to the runner (rslave, `deploy/tenant-compose.workspace.yml`) but not to the daemon. The runner's checks then pass, but the job's bind lands on something else: in the worst case the directory beneath the mount point (the host's filesystem, with no size limit), or another slot's filesystem.

**Mitigations already present.**

- Reaching this needs a host or operator change. A tenant cannot cause it.
- The A4 `fsid` comparison protects the runner's view.
- A slot is only re-handed after a wipe, followed by a reserve that runs a fresh check in the daemon's view.

**Smallest fix.**

- Document that a host-side remount requires restarting the tenant daemon and the runner.
- Or, more strongly, run the existing check container at the first create after a runner start, or after any `/v1/info` probe change, and cache "agreed" per slot and fsid. That needs no new mechanism.

**Not checked.** Whether the tenant daemon runs in its own mount namespace. That needs the host.

### L3 (Low): the wipe report does not name the filesystem it emptied

**Where.** `WipeReport` (`wipe/mod.rs:176-185`) has no `f_type` or `fsid`. On `emptied`, `wipe()` deletes the marker (`slots/ops.rs:576-580`). The runner checked its own view before the run (`:534-545`) but never confirms that the wipe container saw the same filesystem.

**Impact.** If the daemon's bind differs from the runner's view (as in L2), the wipe may empty some other directory and the runner frees a slot that still holds data.

**Why this is low.** It fails closed at the next step: `reserve_unmarked` runs a check container that requires `entries == Some(0)` and `daemon_view_agrees`. So the data is never handed to another owner. The marker is still lost, though, and the slot's data is then orphaned rather than attributed.

**Smallest fix.** Add `fsid` and `f_type`, read with `fstatvfs`/`fstatfs` on the root descriptor that `open_root` returns, to `WipeReport`. In `wipe()`, delete the marker only when they equal the pre-run `facts` (with the same "compare when both give one" rule as `daemon_view_agrees`). Otherwise answer `wipe_failed` and keep the marker.

### L4 (Low, availability): re-listing from offset 0 is quadratic in directory width

**Where.** `list_batch` (`wipe/walk.rs:252-266`) uses `Dir::read_from`, which in rustix 1.1.6 is `openat(fd, ".")` (a fresh open file at offset 0). `empty` calls it once per batch of 256 (`:616`).

**Path.**

1. ext4 never compacts a directory or frees its blocks when entries are removed, so each new listing re-reads every already-emptied block before it reaches live entries.
2. For a directory of N entries, the cost is about N/256 listings × a share of the directory's blocks, which is quadratic.
3. A previous owner with a large slot (millions of inodes) can push a wipe past `WIPE_TIMEOUT` (30 min) on every call.

**Mitigation.** Progress is durable and `wipe_running` lets the call be resent, so this is availability only and finite.

**Fix.** Keep one `Dir` open per directory and continue reading it after each batch is removed. POSIX lets readdir skip or repeat removed and added entries but never untouched ones. Rely on the existing final re-list-until-empty as the proof. This keeps the 256-name bound.

### L5 (Low, defence in depth): the check container mounts the slot read-write

**Where.** `oneoff_spec` (`profile.rs`) gives both roles `read_only: false` on the slot bind. `check-slot` modifies nothing (`wipe/check.rs`).

**Fix.** Set `read_only: role != SlotRole::Check` for the slot mount; the report bind stays writable. `expected`/`normalise` and the `docker.rs` doc line need the same change.

### I1 (Info): tenant file names reach the API unescaped except for invalid UTF-8

`render` (`wipe/walk.rs:271-289`) keeps valid UTF-8, including C0/C1 controls, ESC and bidi overrides. The runner does not log the path (`slots/ops.rs:588-589`), and the CLI passes each entry through `sanitize` (`stratum-node-cli/src/workspace.rs:456`). Any other consumer of `workspace_wipe_incomplete` (web UI, logs further downstream) should do the same. Escaping controls in `render` as `\xNN` too would make the API itself safe.

### I2 (Info): recovered inodes in the host-owned `lost+found`

A root-level `lost+found` owned by another user is kept and not counted (`walk.rs:498-500`, `check.rs:47-55`). If e2fsck ever recovers a previous owner's orphaned inodes into it, they survive the wipe. Neither 65532 nor the next owner can read it, so nothing leaks, but the data remains. The host script's own check (`stratum-host.sh:769-770`) looks inside `lost+found`. Keep that check in the operator's runbook after any fsck.

---

## What I checked and found sound

**The wipe walk (`wipe/walk.rs`).**

- **Links and special files.** Every entry is examined with no-follow `statx` relative to its parent's descriptor. Anything that is not a directory is `unlinkat`ed by name, so a link goes and its target is never touched. FIFOs and devices are never opened.
- **Swaps between examine and act.**
  - A swap to a directory makes `unlink` fail `EISDIR`, which is a blocked `io_error`.
  - A swap to a link or file before the open gives `ELOOP` or `ENOTDIR`, and the name is unlinked.
  - Every opened directory is `statx`ed again by descriptor for device, inode and mount ID (A2), including the `..` climb (`climb`, `:588-603`).
- **Mounts.** `openat2` with `RESOLVE_NO_SYMLINKS | NO_XDEV | BENEATH`. The fallback on `ENOSYS`/`EPERM` is followed by the descriptor mount check either way. An unknown mount ID refuses (`MountCheck::Unknown`), including at the root (`open_root`, `:708-710`).
- **Permission repair (A1).** An `O_PATH | O_NOFOLLOW | O_DIRECTORY` handle is checked for kind, uid and device/inode, then `chmodat("/proc/self/fd/<n>")`. The result is verified by re-`statx`. There is no chmod by name and no fallback (`repair_unavailable`). The root is repaired the same way. (`fchmodat2` with `AT_EMPTY_PATH`, Linux 6.6 and later, would avoid needing `/proc`. That is optional.)
- **Directories of other users.** Only `rmdir` is attempted (it succeeds when empty), otherwise `not_owned`. Root-level `lost+found` is kept only if it is a directory of another uid. A file of that name is removed.
- **Termination.** A batch that removes nothing and descends nowhere is `changed`. A directory that `rmdir` called non-empty and that then lists empty is `changed`. Either way the walk cannot loop forever.
- **The rustix `Dir` corner.** rustix's `Dir` ends silently on `getdents` → `ENOENT` (a deleted directory). Below the root this leads to `changed` (never `listed`) or to a re-`rmdir` in the parent. The root is a mount root and cannot be deleted. The `Dir` buffer is capped at 1024 × `sizeof(linux_dirent64)` (rustix 1.1.6, `linux_raw/fs/dir.rs:251`).
- **Descriptors.** The root, the current directory, a transient parent or listing or handle: a fixed number at any depth. Memory per batch is at most 256 names of 255 bytes or fewer. The depth stack is the exception (M1).
- **Reporting a done wipe.** `emptied` is reported only after `fchmod` and a `syncfs` that succeeded (A3). A sync failure is blocked `sync_failed`. A blocked run still `fsync`s, best effort, and reports blocked. The walk has no path that returns `Emptied` after an error; every `?` maps to `Stop`.
- **Rerun after a kill.** Every removal is one system call. A killed run writes no report and exits 137. The report file is opened, without `O_CREAT`, before anything is deleted.
- **Paths in reports.** They are capped at 1024 bytes without splitting a character or an escape. A report is at most about 6 KiB even with JSON-escaped controls, well under `REPORT_MAX_BYTES`.

**The report file (`slots/marker.rs:432-497`, `slots/ops.rs:740-781`, `wipe/mod.rs:242-321`).**

- **Creation.** `prepare_report` unlinks and then `O_CREAT | O_EXCL | O_NOFOLLOW` creates a fresh inode before each create. A file bind binds the inode, so a stale one-off container, still running after `wipe_running` or left from before a runner restart, writes only to an unlinked inode.
- **Where it lives.** It is inside `markers/reports/` (mode 0700, owned by the runner, never mounted into a job). Mode 0666 is reachable only through the bind.
- **Reading it back.** `O_NOFOLLOW | O_NONBLOCK`, a regular-file check, and a read of at most 64 KiB + 1. It is parsed with `deny_unknown_fields`, a `mode` tag, a version check and the emptied/blocked consistency rule. It is accepted only from a container that exited 0 (`OneOff::report`), and is unlinked whatever it held.
- **Check versus wipe.** A check report cannot be taken for a wipe report, or the reverse (`Some(Report::Wipe(..))` / `Some(Report::Check(..))`). Check and wipe share the file name, but the busy flag, the `remove_oneoff(&check)` before a wipe and the refusal while a wipe container runs (`ops.rs:410-416`) keep them apart.
- **Who writes it.** The wipe container runs the runner's own image, with an empty `Env` and a fixed `Cmd`. A previous owner can affect it only through the walk's input.

**Markers (`slots/marker.rs`).**

- Every marker file is opened relative to a held `markers/` descriptor with `O_NOFOLLOW | O_NONBLOCK`, with a regular-file and size check.
- Malformed, incoherent, oversized or non-regular content reads as `Unreadable`, never as `Absent`.
- Another node's marker reads as `OtherNode`.
- Writes go to an `O_EXCL` temporary file with a random name, then `fsync`, `renameat` and an `fsync` of the directory.
- Startup refuses a `markers/` that is not 0700 and owned by the runner. Stale temporaries and reports are cleared there.

**Handing a slot only to its owner (`slots/ops.rs`, `service.rs`).**

- **The mount check.** `workspace_for` runs under the owner's turn. It requires a present marker of this node whose `identity()` equals (owner, generation) and with no `wipe_begun_at`, the slot not busy, and the probe's mount, ext4, owner, size and `fsid` checks against the marker (A4). Only then does `mount_workspace` add the bind.
- **Configured slots only.** Validation accepts only configured slots, so the source path is never built from request text.
- **Reserve.** It writes only after an empty check and the view agreement, and re-reads the facts afterwards for the same size and `fsid`.
- **Wipe.** It takes the turns of the owners involved in key order and refuses while any container of those owners, or labelled with the slot, or mounting its source, exists in any state. It sets the busy flag, re-reads the marker, and records `wipe_begun_at` before any container starts. A create racing a wipe either is found by `refuse_in_use` or finds the slot busy or the marker marked as wiping.
- **No-marker states.** A wipe-only marker, a marker with an unreadable identity, or an absent marker never lets a job mount.

**The probe (`slots/mod.rs:361-473`).**

- `O_PATH | O_DIRECTORY | O_NOFOLLOW` relative to a held root descriptor. The slot name is checked by grammar before any system call.
- "Mount point" means another mount ID or another device. Without mount IDs only another device counts, so a bind of the same filesystem reads as not mounted and is refused.
- The `fsid` text has one definition, shared with `check-slot`.

**The runner's own image (`slots/ops.rs:178-208`, `cli.rs:234-251`).**

- The lookup takes the hostname, requires 12 to 64 lower-case hex characters, inspects that container, requires `org.stratum.runner` equal to this node's DID, and parses `Image` as an image ID.
- Docker resolves an inspect by exact ID, then name, then ID prefix. Every name the runner creates starts `stratum-` (`container_name`, `slot_container_name`), and only the runner creates containers on that daemon, so the lookup cannot be steered to a tenant's image.
- The image must exist and declare no volume (`service.rs`, `start_with_slots`).

**The one-off container profile (`profile.rs`, `oneoff_spec`).**

- As uid 65532 with `cap_drop ALL`, `no-new-privileges`, a read-only root, no network, private IPC and cgroup namespaces, logging off and no restart.
- Exactly two binds, both built from runner configuration, never from a request.
- Slots are mounted `nodev,nosuid,noexec` on the host.

**`fake` gating.**

- `FakeSlotProbe`, `--fake-slot-facts` and `STRATUM_WIPE_STOP_AFTER` exist only under `cfg(any(test, feature = "fake"))`.
- No other crate depends on `stratum-runner`, so feature unification cannot enable `fake`.
- `deploy/Dockerfile:113-119` builds `-p stratum-runner --bin stratum-runner` without features.

**Integers.**

- Byte counts use `saturating_mul`, and conversions use `try_from` with fallbacks.
- `removed` is a `u64` that grows by one per removal.
- The size fields of `check-slot` and `marker` cannot overflow a parse, because serde rejects out-of-range values as `Malformed`.

## Where the fakes diverge from the kernel (and what that hides)

- **The fake engine runs the wipe as a host process** with the bind sources as arguments: no 256 MiB limit, no PID limit, not uid 65532, and a plain directory instead of a mount. So the tests do not exercise:
  - the memory bound (M1);
  - the root's real mount ID differing from its parent's;
  - permission behaviour as a non-owner.

  The descriptor-level logic is the same code, so the rest is covered.
- **`FakeSlotProbe::daemon_view_agrees` always returns `true`** (`slots/mod.rs:513-515`), so no end-to-end test exercises `daemon_view_differs`. Unit tests cover `daemon_view_agrees` directly (`slots/mod.rs:976-1002`), which is enough for the function. Exercising the wiring would need a fake knob.
- **The walk's seams (`walk.rs:790-880`) change only reported metadata.** For example, a "foreign" uid is `uid + 1`, so `rmdir` and `chmod` still succeed as the real owner. The `not_owned` and `repair_unavailable` paths are covered as decisions, not as kernel refusals.
- **Mount IDs and `openat2`** are never exercised under the tenant user namespace and the daemon's seccomp profile. If the profile returned something other than `ENOSYS`/`EPERM` for `statx` or `openat2`, the walk would block with `io_error`. That fails closed, but the slot would then be unwipeable on that host. The host trial (plan §8) must confirm both.

## What I could not check

- The behaviour of `statx` `STX_MNT_ID` and `openat2` inside a container started by the tenant daemon (its user namespace and seccomp profile), and the real `/proc/self/fd` chmod as 65532. This needs the host trial.
- Whether the tenant daemon resolves binds in the same mount namespace as the host's `findmnt`, and whether rslave propagation reaches it (L2).
- The real kernel OOM behaviour and the exact depth at which M1 triggers. The figures above are arithmetic from the struct size and `mke2fs` defaults; I did not run them.
- The controller and store sides of the slot life cycle (`stratum-controller/src/work/slots.rs`, `stratum-store/src/slot.rs`). They were outside this brief, except where `ops.rs` relies on them.
