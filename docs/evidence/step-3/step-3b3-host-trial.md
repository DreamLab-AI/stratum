# Step 3b-3 trial on the target host (E3b.36a, E3b.37a)

Run on 6 December 2026 on the target host: a second node project on the node
daemon and a tenant project with the workspace override on a separate rootless
tenant daemon (Docker 29.9.2 each, systemd 262, btrfs storage), beside the
operator's own Step 2 node. All eight images (`node`, `signer`, `gate`, `pod`,
`pod-proxy`, `runner`, `report`, `probe`) were built on the host from an export
of `v0.1.0-alpha.6` and the `0.1.0-alpha.6` crates on crates.io (`deploy/Cargo.lock`
SHA-256 `8b28fd10a8a88e3f490956d8c0a46bff637a16f1e4df3bca187a13c61d8e1f04`).
Keys were throwaway. The trial used its own project name, ports, volumes,
bridges and 3 × 1 GiB workspace slots, and everything it created was removed
afterwards; the images, the bridge parent directory and the `user.slice`
drop-in were kept.

Hosts, users, UIDs, keys and paths are replaced by placeholders throughout.

The first real run of `stratum-host.sh add-slots` on btrfs found one defect
(two mechanisms of the same class: `mkfs.ext4` discard and kernel `ext4lazyinit`
punching holes in the preallocated slot image), listed under
[Found and changed](#found-and-changed). With that fix in `stratum-host.sh`,
every check in E3b.36a and E3b.37a passed.

## E3b.36a: host preparation and slot creation

`stratum-host.sh prepare` installed the `user.slice` drop-in (`item 5 tenant
cgroup slice`), created the trial bridge directories and loaded `stratum-runner`,
`stratum-report` and `stratum-probe` (`0.1.0-alpha.6`) into the tenant daemon.

`stratum-host.sh add-slots --slot-dir <slot dir> --workspace-root <workspace root> --slots 3 --usable-size 1GiB`
(target `1073741824` usable bytes, btrfs with `chattr +C`):

```text
item 7 workspace slots: checked: tenant-mapped 65532 is <tenant mapped>:<tenant mapped>
item 7 workspace slots: created slot directory <slot dir> (copy-on-write off)
item 7 workspace slots: created workspace root <workspace root>
item 7 workspace slots: created <workspace root>/markers (owner <tenant user>, 0700)
      slot0 attempt 1: file 1073741824 bytes, usable 1003638784 bytes (target 1073741824)
      slot0 attempt 2: file 1154584576 bytes, usable 1082966016 bytes (target 1073741824)
item 7 workspace slots: created slot0: file 1154584576 bytes (1101.1 MiB), usable 1082966016 bytes (1032.8 MiB), overhead 71618560 bytes (6.2%)
      slot1 attempt 1: file 1073741824 bytes, usable 1003638784 bytes (target 1073741824)
      slot1 attempt 2: file 1154584576 bytes, usable 1082966016 bytes (target 1073741824)
item 7 workspace slots: created slot1: file 1154584576 bytes (1101.1 MiB), usable 1082966016 bytes (1032.8 MiB), overhead 71618560 bytes (6.2%)
      slot2 attempt 1: file 1073741824 bytes, usable 1003638784 bytes (target 1073741824)
      slot2 attempt 2: file 1154584576 bytes, usable 1082966016 bytes (target 1073741824)
item 7 workspace slots: created slot2: file 1154584576 bytes (1101.1 MiB), usable 1082966016 bytes (1032.8 MiB), overhead 71618560 bytes (6.2%)
add-slots: done; 3 slot(s) present. Members are told the usable size, never the file size.
```

After 5 seconds and `sync`, `stratum-host.sh check` with the item 7 arguments
reported `PASS` on items 0 through 7 (`3 healthy slot(s)`), `lsattr` showed
`C` (No_COW) on `<slot dir>` and all three `.img` files, and
`systemctl list-dependencies user@<tenant uid>.service` listed all three mount
units with `Before=user@<tenant uid>.service`.

### X5b: overhead at the default 10 GiB usable size

When the host's main multi-tenant node was subsequently provisioned with 8 slots
at `--usable-size 10GiB` (`10737418240` bytes, matching `limits.workspace_bytes_per_tenant`
default), every slot settled on attempt 2 with:

- File size: `11,135,000,576` bytes (`10,619.2 MiB`)
- Usable size: `10,834,272,256` bytes (`10,332.4 MiB`)
- Overhead: `300,728,320` bytes (**`2.7%`** of file size, vs. `6.2%` at `1 GiB`)

All 8 slots passed `stratum-host.sh check` after `sync` and were discovered by
the runner as `free`.

## Start and `rslave` propagation

- Node project (`node`, `signer`, `gate`, `pod`, `proxy`) claimed, configured
  with `limits.workspace_bytes_per_tenant=1073741824`, `membership.removal_grace_days=0`,
  and post-quantum `age` recipients (both signer and backup).
- Tenant project started with `-f deploy/tenant-compose.yml -f deploy/tenant-compose.workspace.yml`.
  **Rootless Docker 29.9.2 accepted `propagation: rslave` on `/run/workspaces`
  without fallback.** The runner discovered its own wipe image via hostname and
  the `org.stratum.runner` label.
- `/readyz` reported `ready` (`build.version: 0.1.0-alpha.6`), and
  `stratum workspace list` listed `slot0`, `slot1` and `slot2` as `free`,
  `usable 1082966016 bytes`.

## Installs, E3b.13 and E3b.16 with workspace slots

- Approved `stratum-probe` (`0.1.0-alpha.6`) with `workspace: "write"`.
- Members A (`--workspace write`) and B (`--workspace read`) consented
  concurrently: pre-consent showed `at least 1073741824 bytes usable ... Workspaces
  are not backed up, and the operator can read them`; post-consent printed
  `workspace slot0: 1082966016 bytes usable` (A) and `workspace slot1: 1082966016 bytes usable` (B).
  Neither shared a slot.
- Backup #1 (Format 3) was taken while `slot2` was `free` and copied off the volume.
- Member C joined and consented (`--workspace write`), receiving `slot2`.
- **E3b.13 (`docker inspect` of A's and B's running job containers):**
  `User: 65532:65532`, `ReadonlyRootfs: true`, `CapDrop: ["ALL"]`, `CapAdd: null`,
  `SecurityOpt: ["no-new-privileges"]`, `Privileged: false`, `Devices: null`,
  `NetworkMode: none`, `IpcMode: private`, `CgroupnsMode: private`,
  `LogConfig: none`, `Tmpfs: /tmp size=33554432,noexec,nosuid,nodev`.
  `Mounts` contained exactly two binds: the owner's own slot at `/workspace`
  (`RW: true` for A on `slot0`, `RW: false` for B on `slot1`, `Propagation: rprivate`)
  and the owner's own lease directory at `/run/stratum` (`RW: false`).
- **E3b.16 (probe inside A's and B's containers):**
  - A (`slot0`, `/dev/loop0`, `rw,nosuid,nodev,noexec`, `ext4`, root `65532:65532` mode `0700`):
    `workspace-write` and `workspace-read` round-tripped `a-hello.txt`;
    `workspace-exec` refused with `EACCES` (os error 13, `noexec` enforced);
    `workspace-list` showed `["a-hello.txt", "lost+found"]`.
  - B (`slot1`, `/dev/loop1`, `ro,nosuid,nodev,noexec`, `ext4`, distinct `fsid`):
    `workspace-write` refused with `EROFS` (os error 30);
    `workspace-list` showed `["lost+found"]` (no visibility of A's slot or files).

## E3b.28: `ENOSPC`, unmount/quarantine/reinstate, and restore

| Check | Measured / observed |
|---|---|
| Fill `slot0` to `ENOSPC` (A) | `workspace-fill` stopped with `ENOSPC` (os error 28) at **`1,082,130,432` bytes written** against `1,082,966,016` reported usable bytes — **0.077% difference** (within the 1% bound). |
| B's `slot1` across A's fill | `available_bytes` `1,082,966,016` before and `1,082,966,016` after (0 bytes changed). |
| Host `<slot dir>` filesystem across A's fill | Free bytes `555,987,324,928` before and `555,987,206,144` after (~118 KiB metadata noise only; 0 bytes of the 1 GiB fill leaked to the host). Operator's Step 2 node remained `ready`. |
| Unmount `slot2` without restarting runner | C wrote `c-persist.txt`. Root stopped `slot2`'s `.mount` unit; live `rslave` propagated the unmount to the runner with no runner restart. `slot2` became `quarantined` (owner kept = C, cause `not_mounted`) in **2 s**. |
| C's job while `slot2` is quarantined | Failed immediately (`state: failed`, `outcome: workspace_unavailable`, `attempts: 0`). Underlying directory `<workspace root>/slot2` remained empty. |
| Remount `slot2` and reinstate | Root started `slot2`'s `.mount` unit (no runner restart); `stratum workspace reinstate slot2` returned `slot2` to `assigned`; C's next job read back `c-persist.txt` intact. |
| Restore Backup #1 (where `slot2` was `free`, while `slot2`'s marker named C) | Offline `restore` + `verify-restore` passed. Within **1 s** of node start, `slot2` was `quarantined` with owner NULL, cause `marker_on_free_slot`, and quarantine marker naming C. |
| Wipe quarantined `slot2` | First call (immediately after node start, while C's exited container from the prior step still existed on the tenant daemon) answered `409 workspace_in_use` (exit 48), deleting nothing. After reconcile swept the exited container, retrying with the same `--operation-id` wiped `slot2` (`1 entries removed`, **1 s**), returning `slot2` to `free`, removing its marker and keeping `lost+found`. |

## E3b.29: planted entries, purge, wipe refusals, crash recovery, re-admission

1. B withdrew its read-only installation, installed `stratum-probe` with
   `--workspace write` (reusing `slot1`), and ran `workspace-plant` (58 entries:
   symlink `planted/link -> /etc/hostname`, `chmod 000` directory `planted/locked-dir`
   with files, `chmod 000` file `planted/locked-file`, 50-deep directory chain).
2. B was suspended (`--wait`), removed (`--no-archive`), and after the 120 s
   minimum grace purged offline. `slot1` transitioned to `wipe_pending`.
3. Re-inviting B before wipe failed with **`409 workspace_present` (exit 47)**.
4. Root mounted a `tmpfs` at `<workspace root>/slot1/nested-mnt` with a
   sentinel file inside. `stratum member wipe-workspace <B>` failed with
   **`409 workspace_wipe_incomplete` (exit 49)** naming `nested-mnt: mount_point`;
   the sentinel file inside the nested mount remained intact and `slot1` kept
   its state and marker. Root unmounted and removed `nested-mnt`.
5. 6,000 additional files were planted under `slot1/bulk/`. `wipe-workspace`
   was started and its `-wipe-slot1` container was killed with `docker kill`
   mid-run. The client exited 45 (`runner_unavailable`, "the wipe may still be
   running"); `workspace list` showed `slot1` as `wipe_pending ... wiping wipe begun`.
6. Rerunning `wipe-workspace` finished cleanly: **`wiped slot1: 1780 entries removed`**
   (**<1 s** for the remainder), transitioning `slot1` to `free`, deleting
   `markers/slot1`, preserving `lost+found` and leaving `/etc/hostname` intact.
7. Re-inviting B afterwards succeeded.

## E3b.33: runner and node-project mounts

- `stratum-trial-runner-1`: `NetworkMode: none`; mounts only the tenant cgroup
  slice (`ro`), the runner bridge (`rw`), `<workspace root>` (`rw`, `rslave`)
  and the tenant Docker socket (`rw`).
- None of the five node-project services (`node`, `signer`, `gate`, `pod`,
  `proxy`) mounted `<workspace root>`.

## Teardown and operator node comparison

- Member A was withdrawn, suspended, removed, purged and `slot0` wiped (`1 entries removed`).
  `workspace list` showed all three slots `free` and `markers/` held no markers.
- Stopping the tenant project cleanly removed `runner.sock`; `lease/` was also
  empty. `stratum-host.sh undo` for the trial project cleared `markers/reports/`
  and removed all three slots (mount units, images, mount points), `<slot dir>`,
  `<workspace root>` and the trial bridge directories on the first attempt with
  no manual cleanup.
- The trial node project (`down -v`) and working files were removed.
- Operator's Step 2 node before vs. after teardown: identical container IDs,
  images, start timestamps, `RestartCount: 0`, published ports, mounts, volumes,
  network IDs and `/readyz` response. Zero loop devices and zero managed mount
  units remained.
- Kept: the `0.1.0-alpha.6` images on both daemons, `<bridge parent>`, and the
  `user.slice` drop-in.

## Found and changed

| Finding | Cause | Change |
|---|---|---|
| `stratum-host.sh add-slots` failed the preallocation (`alloc >= fsize`) check on btrfs + loop devices, first immediately after `mkfs.ext4` (`alloc` dropped ~88%) and then ~2 s after mounting (`alloc` dropped by ~18.06 MiB, the exact size of the 70,560 × 256-byte inode tables). | Two mechanisms punched holes in the `fallocate`d file: (1) modern `mke2fs` enables discard by default on regular files, punching holes during format; (2) default `lazy_itable_init=1` causes the kernel's `ext4lazyinit` thread to zero inode tables via `REQ_OP_WRITE_ZEROES` after mount, which the Linux `loop` driver translates into `FALLOC_FL_PUNCH_HOLE`. Additionally, the attempt-2 size calculation was not rounded to a 4 KiB ext4 block boundary. | Pass `-E nodiscard,lazy_itable_init=0,lazy_journal_init=0` to `mkfs.ext4` and round enlarged slot sizes up to a 4096-byte boundary in `deploy/host/stratum-host.sh`. Verified with `add-slots`, `sleep 5 && sync`, and `check` passing all 3 slots with full preallocation (`alloc == fsize`) and `C` (No_COW) intact. |
