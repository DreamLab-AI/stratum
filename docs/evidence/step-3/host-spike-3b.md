# Step 3b host spike: experiments X1, X2, X3, X5, X8

Run on 4 December 2026 on the target host, against the Step 3b contract draft
(`docs/expectations/step-3b.md`, commit `6a8b078`). This was a spike, not the
trial: no Stratum binary ran. Throwaway containers from stock images (`alpine:3`,
`busybox:1`, `python:3-alpine`, `docker:29-cli`) stood in for the runner, the
proxy, the controller and job containers.

Placeholders: `<tenant daemon user>` (new for this spike) and `<node daemon user>`
(the operator's existing node), with UIDs `<tenant uid>` and `<node uid>`;
`<tenant home>`; `<scratch>` for a root-owned 0755 directory on the data
filesystem outside every home directory. Subordinate UIDs appear as offsets from
each user's range start: `<tenant sub>+N`, `<node sub>+N`.

## Summary

| Question | Answer |
|---|---|
| X1 cgroup v2, systemd driver | Yes, on both daemons |
| X1 controllers delegated | `cpuset cpu io memory pids` already delegated to every user. The distribution ships the drop-in. **Item 4 is not needed on this host** |
| X1 `--cpus`, `--memory`, `--pids-limit` | All applied in the container's cgroup and enforced in behaviour |
| X1 undelegated controller | Not tested. The condition could not be produced without writing under `/etc` |
| X1 runner reads a sibling's limits | Not by the draft's route (`/proc/<pid>/cgroup`). It works with a read-only bind of the tenant's own cgroup subtree, or with `--cgroupns host` |
| X1 `--storage-opt size=` | **Silently accepted and not applied** (storage driver `overlayfs`, the containerd snapshotter). The volume `size` option is refused |
| X2 sockets across the two daemons | Works both ways, read-only mount included, but **only with more ACL entries than item 6 lists and a `chmod` of the socket by its creator** |
| X2 bind source outside the daemon user's home | Accepted |
| X2 SO_PEERCRED across daemons | `pid=0 uid=65534 gid=65534` (overflow IDs). It identifies nothing |
| X3 runner as container UID 0 drives the tenant daemon | Yes: list, create, start, stop, kill. Container UID 65532 is refused |
| X3 `live-restore` | Off by default. A daemon restart stops containers that have no restart policy |
| X3 restart policies | `always`, `unless-stopped` and `on-failure` containers come back after a daemon restart and after a user-manager restart |
| X3 `loginctl terminate-user` on a lingering user | The manager and daemon stay down until something starts them again (here, `enable-linger` re-run) |
| X3 CLOCK_MONOTONIC | Same clock on both daemons and the host |
| X5 disk image | Writes stop with `ENOSPC` at 99.7% of `df`'s available space, which is 87.9% of the image file. `noexec` holds. Nothing in the container exceeded it. Mounting needs root |
| X5 btrfs quotas | Off. Not enabled |
| X8 stop and kill | `stop -t 0`: median 70 ms, max 75 ms. `kill`: median 62 ms, max 73 ms (time until the container has exited and its cgroup is gone). No process survived in 40 runs |

## Host and daemon

| Item | Value |
|---|---|
| Kernel | 7.3.1 (CachyOS) |
| systemd | 262 |
| Docker Engine (both daemons) | 29.9.2, containerd `b7a2526`, rootlesskit 3.3.0, slirp4netns 1.3.7 |
| CPUs, RAM | 48; 251 GiB RAM, and about 251 GiB of swap |
| Tenant daemon data root | `<tenant home>/.local/share/docker`, on btrfs (the one data filesystem, which also holds `/` and `/home`), copy-on-write on |
| Storage driver | `overlayfs`, driver type `io.containerd.snapshotter.v1` (not `overlay2`) |
| Security options | `seccomp`, `rootless`, `cgroupns` |
| Rootful (system-wide) Docker | Running. Left alone |

### Setting up the tenant daemon (items 1, 2, 3, 5)

The node daemon was installed from Docker's static `docker-rootless-extras`
tarball into its user's `~/bin`, with slirp4netns added separately. The engine
and CLI come from the distribution package. The tenant daemon was set up the
same way. The tarball for 29.9.2 from download.docker.com and slirp4netns 1.3.7
from its GitHub release have the same SHA-256 as the node user's copies.

```
useradd -r -m -d <tenant home> -s /bin/bash <tenant daemon user>
usermod --add-subuids <tenant sub>-<tenant sub+65535> --add-subgids <same> <tenant daemon user>
loginctl enable-linger <tenant daemon user>
install -o <tenant daemon user> -m 0755 dockerd-rootless-setuptool.sh dockerd-rootless.sh rootlesskit slirp4netns <tenant home>/bin/
# as <tenant daemon user>, with XDG_RUNTIME_DIR and DBUS_SESSION_BUS_ADDRESS set:
dockerd-rootless-setuptool.sh install
```

- `useradd -r` creates no subordinate range. Item 2 has to add one explicitly.
  The range chosen starts right after the node user's, so the two do not overlap.
- The setup tool did **not** abort even though rootful Docker was running, and
  no `--force` was needed. The tool aborts only when `/var/run/docker.sock` is
  writable by the installing user (`[ -w /var/run/docker.sock ]`). The tenant
  user is in no group that can write it. So the tenant user must not be added
  to the `docker` group, both for this check and because that group is
  root-equivalent.
- The tool **failed half-way**. It started the daemon, then ran
  `$BIN/docker version`, and there is no `~/bin/docker` because the CLI is in
  `/usr/bin`. So it never reached `systemctl --user enable docker.service` or
  the `rootless` context. As left, the daemon would not have come back after a
  reboot. The fix: `ln -s /usr/bin/docker <tenant home>/bin/docker`, then
  re-run the tool, which completed. The node user's unit is enabled, so the
  same gap was presumably closed by hand there.

## X1: cgroups and limits

**Delegation.** `cgroup.controllers` under `user@<uid>.service` reads
`cpuset cpu io memory pids` for every user on the host, the tenant included,
from the first login. Two sources give this:

```
/usr/lib/systemd/system/user@.service            Delegate=pids memory cpu         (package systemd 262.1)
/usr/lib/systemd/system/user@.service.d/delegate.conf  Delegate=cpu cpuset io memory pids  (package cachyos-settings)
```

Facts §5.2 says a user gets only `memory` and `pids` by default. That does not
hold on this host: its systemd package's own unit already delegates `cpu`.
Whether upstream systemd 262 ships the same line was not checked against
upstream sources. No drop-in under `/etc` was
written, so the per-instance drop-in question in X1 was not tested. On this host
it is not needed. Delegation rests on distribution files, which a package
upgrade could change, so the runner's check of the applied limits is what
actually guarantees them.

**Limits applied.** `docker run --cpus 1 --memory 64m --memory-swap 64m --pids-limit 32`:

```
HostConfig: NanoCpus=1000000000 Memory=67108864 MemorySwap=67108864 PidsLimit=32 CgroupnsMode=private
cgroup:     /user.slice/user-<tenant uid>.slice/user@<tenant uid>.service/user.slice/docker-<full id>.scope
cpu.max=100000 100000  memory.max=67108864  memory.swap.max=0  pids.max=32
```

The same values appear inside the container (its own `/sys/fs/cgroup`, cgroup
`0::/`) and at the host path. Setting `MemorySwap` equal to `Memory` gives
`memory.swap.max=0`, which matters here because the host has 251 GiB of swap.

**Behaviour.**

| Test | Result |
|---|---|
| Fork loop under `--pids-limit 32` (python `os.fork`) | 31 children, then `BlockingIOError(11, 'Resource temporarily unavailable')`. `pids.current 32`, `pids.events max 1`. A `docker exec` into the full container also fails: `runc init ... unable to spawn stage-1: Resource temporarily unavailable`. busybox `sh` exits with status 2 when it cannot fork |
| Allocate 200 MiB under 64 MiB, no swap | Exit 137, `OOMKilled=true` |
| `dd` 100 MiB into a 512 MiB tmpfs under 64 MiB | The writer is OOM-killed at 56.7 MiB written. The file stays: `shmem 59457536`, `memory.current` at the limit, `memory.events oom_kill 1`. The container keeps running with its memory held by the tmpfs |
| 4 busy loops under `--cpus 1.5`, 10 s | 1.501 CPUs used. `nr_throttled 120` |

**Undelegated controller.** Not tested. A runtime-only
`systemctl --user set-property --runtime user.slice DisableControllers=cpu`
for the tenant user did not remove `cpu` from new container scopes: `cpu.max`
was still applied. It was reverted. Producing the condition properly would
need a change under `/etc`. The draft's rule (read the cgroup, fail with
`limits_not_applied`) is what covers this case.

**Reading a sibling's limits from a container holding the socket.** A job
container was started with `--cpus 0.5 --memory 96m --pids-limit 40`. A runner
container (`docker:29-cli`, container UID 0, tenant socket mounted) was then
tried in five set-ups:

| Runner set-up | Result |
|---|---|
| Default (private cgroup and PID namespaces) | `State.Pid` from `docker inspect` is a host PID: not visible in the runner's `/proc`. Its own `/sys/fs/cgroup` is only itself. **Not readable** |
| `--pid host` | `/proc/<pid>/cgroup` is visible but reads `0::/../docker-<id>.scope`, relative to the runner's own cgroup namespace and with no root it can open. **The draft's route does not work** |
| `--cgroupns host` | `/sys/fs/cgroup/user.slice/user-<tenant uid>.slice/user@<tenant uid>.service/user.slice/docker-<full id>.scope/{cpu.max,memory.max,pids.max}` read correctly (`50000 100000`, `100663296`, `40`). The whole host hierarchy is visible, read-only |
| `-v /sys/fs/cgroup:/hostcg:ro` | Same path under `/hostcg`; read correctly; whole host hierarchy visible |
| `-v /sys/fs/cgroup/user.slice/user-<tenant uid>.slice/user@<tenant uid>.service/user.slice:/cg:ro` | `/cg/docker-<full id>.scope/*` read correctly. Only the tenant daemon's own container scopes are visible; writing `pids.max` gives `Read-only file system`. A long-lived runner started first also reads a job created after it (`25000 100000`, `83886080`, `memory.swap.max 0`, `20`). **The narrowest working option** |

The full container ID comes from the create response or `docker inspect`. The
API's stats endpoint (`/containers/<id>/stats?stream=false&one-shot=true`)
reports `memory_stats.limit 100663296` and `pids_stats.limit 40` but no CPU
quota, so it cannot replace reading `cpu.max`.

**Storage options.**

```
docker run --storage-opt size=10m alpine:3 sh -c 'dd if=/dev/zero of=/f bs=1M count=50; df -h /'
  52428800 bytes copied ... overlay 951.9G ... /      # 50 MB written; no error; limit not applied
docker inspect: HostConfig.StorageOpt=map[size:10m]   # recorded, ignored
docker volume create --opt size=10m x3b-vol
  Error response from daemon: create x3b-vol: quota size requested but no quota support
```

Facts §5.4 inferred that `--storage-opt size=` would be unavailable rootless.
It is worse than unavailable: the daemon accepts it without error and does not
apply it. The contract does not use it. Nothing should ever pass it expecting a
limit.

## X2: sockets across the two daemons

**Mapped UIDs**, measured by creating a file from each daemon in a bind mount
and reading its owner on the host:

| Container UID | Node daemon → host | Tenant daemon → host |
|---|---|---|
| 0 | `<node uid>` | `<tenant uid>` |
| 65532 | `<node sub>+65531` | `<tenant sub>+65531` |

The offset is 65531, not 65532: container UID 0 is the daemon user, and UID n ≥ 1
maps to range start + n − 1.

**Bind sources outside the home directory.** Both rootless daemons bind-mounted
directories under `<scratch>`. A directory the daemon user cannot traverse fails
at create time. With `-v`, the daemon then tries to create the path itself:

```
error while creating mount source path '<scratch>/lease/<lease>': mkdir <scratch>/lease/<lease>: permission denied
```

With `--mount type=bind,...` a missing source is refused instead:
`bind source path does not exist`. The runner should use `--mount`, so that a
missing lease directory is an error rather than an empty directory created by
the daemon.

**The draft's ACLs alone fail.** Bridges made exactly as item 6 says:

```
install -d -o <node sub+65531> -g <node sub+65531> -m 0700 <scratch>/lease;  setfacl -m u:<tenant uid>:x <scratch>/lease
install -d -o <tenant uid> -g <tenant uid> -m 0700 <scratch>/runner;          setfacl -m u:<node sub+65531>:x <scratch>/runner
```

The proxy stand-in (node daemon, `-u 65532:65532`, lease bridge read-write at
`/bridge`) created `/bridge/<lease>/pod.sock`. The job stand-in (tenant daemon,
`-u 65532:65532`, `<scratch>/lease/<lease>` mounted read-only at
`/run/stratum`) got `PermissionError(13)` on `connect`. Entries were then added
one at a time:

| Step | Lease bridge | Proxy's socket | Result |
|---|---|---|---|
| Draft | `u:<tenant uid>:x` | 0755 (umask 022) | Mount OK; connect `EACCES` |
| + `u:<tenant sub+65531>:x` | as left | 0755 | connect `EACCES` (no write on the socket) |
| + proxy `chmod 0666` | as left | 0666 | **Works** |
| + default ACL `u:<tenant sub+65531>:rwx`, no chmod | as left | `srwxr-x---+`, named entry `#effective:r-x` | connect `EACCES` |
| default ACL + proxy `chmod 0660` | as left | `srw-rw----+` | **Works** |
| remove `u:<tenant uid>:x` | | | Tenant daemon cannot mount the lease directory (the `mkdir` error above) |

A default ACL alone never makes the socket connectable. The kernel applies the
process umask to the mode at `bind()` before inheriting ACLs, so the mask comes
out `r-x`. The process that creates the socket must `chmod` it after `bind()`
(or bind with umask 0).

Runner direction (runner stand-in on the tenant daemon as container UID 0,
creating `runner.sock` in the runner bridge; controller stand-in on the node
daemon as 65532, bridge mounted read-only):

| Step | Result |
|---|---|
| Draft ACL only, socket 0755 | Mount OK (the node daemon mounts the bridge directory itself, and its parent is 0755); connect `EACCES` |
| + default ACL `u:<node sub+65531>:rw`, runner `chmod 0660` | **Works** |

**Commands that worked** (the ones item 6 should list; `<bridge>` is the root-owned
directory holding both bridges, here `<scratch>`):

```
# lease bridge: socket made on the node daemon, connected from the tenant daemon
install -d -o <node sub+65531> -g <node sub+65531> -m 0700 <bridge>/lease
setfacl -m u:<tenant uid>:x,u:<tenant sub+65531>:x <bridge>/lease
setfacl -d -m u::rwx,g::---,o::---,u:<tenant sub+65531>:rwx,m::rwx <bridge>/lease
# the proxy chmods each pod.sock to 0660 after bind()

# runner bridge: socket made on the tenant daemon, connected from the node daemon
install -d -o <tenant uid> -g <tenant uid> -m 0700 <bridge>/runner
setfacl -m u:<node sub+65531>:x <bridge>/runner
setfacl -d -m u::rwx,g::---,o::---,u:<node sub+65531>:rw,m::rwx <bridge>/runner
# the runner chmods runner.sock to 0660 after bind()
```

After `setfacl`, `ls -l` shows `drwx--x---+` because the group bits show the ACL
mask. The mode no longer reads 0700. Every parent of `<bridge>` must be
traversable by both daemon users, which rules out either user's home directory
(the node user's home is 0700).

**Read-only mount.** `connect()` through a read-only bind mount worked in both
directions. Read-only mounts stop writes to the filesystem, not connects to a
socket.

**SO_PEERCRED** (read with python's `socket.getsockopt(SOL_SOCKET, SO_PEERCRED)`
in `python:3-alpine`, `--network none` on both sides):

| Pair | Server sees | Client sees |
|---|---|---|
| Node 65532 ↔ tenant 65532 (lease) | `pid=0 uid=65534 gid=65534` | `pid=0 uid=65534 gid=65534` |
| Tenant 0 ↔ node 65532 (runner) | `pid=0 uid=65534 gid=65534` | `pid=0 uid=65534 gid=65534` |
| Two containers on the tenant daemon | `pid=0 uid=65532 gid=65532` | `pid=0 uid=65532 gid=65532` |

Across the two daemons each side's UID is unmapped in the other's namespace and
shows as the overflow UID. Peer credentials cannot tell a job from the runner,
or one job from another. The only identity a lease socket has is its path, so
the draft's one directory per lease, with each job mounting only its own, is
what isolates leases. The controller cannot authenticate `runner.sock` by peer
credential either.

## X3: the runner, restarts and clocks

**Socket.** `$XDG_RUNTIME_DIR/docker.sock` is `srw-rw----` owned by
`<tenant uid>` (container UID 0), group `<tenant sub>+955`. A `docker:29-cli`
container with `-u 0` and the socket mounted at `/var/run/docker.sock` listed a
sibling, stopped it, started it, killed it, and created and started a new
container. The same container with `-u 65532` gets
`permission denied while trying to connect to the docker API`.

**Daemon restart** (`systemctl --user restart docker` as the tenant user; took
11.6 s). Containers had been started with each restart policy:

| Policy | After daemon restart | After `terminate-user` + `enable-linger` | After `systemctl restart user@<tenant uid>` |
|---|---|---|---|
| none | `exited`, code 137 | stays exited | stays exited |
| `always` | running, restarted | running, restarted | running, restarted |
| `unless-stopped` | running, restarted | running, restarted | running, restarted |
| `on-failure` | running, restarted (presumably because exit code 137 counts as a failure) | running, restarted | running, restarted |

`docker info` reports `Live Restore Enabled: false`. A daemon restart kills
every container with no restart policy, which is the profile the draft fixes.

**`loginctl terminate-user <tenant uid>`** stopped the user manager, the daemon
and `/run/user/<tenant uid>`, and they **did not come back**, although the
linger file was still present (`loginctl show-user` then reports "not logged in
or lingering"). Running `loginctl enable-linger` again started them; so would a
reboot or `systemctl start user@<tenant uid>.service`. A restart of the user
manager (`systemctl restart user@<tenant uid>.service`) returned after 11.3 s.
The socket was back at 11.9 s. Neither action touched the node user's manager (its PID was
the same before and after).

**CLOCK_MONOTONIC.** Readings in a container on each daemon (`docker exec ...
python3 -c 'time.monotonic_ns()'`) were always bracketed by host readings taken
just before and after (three samples each, brackets 56 to 67 ms wide).
`/proc/self/timens_offsets` in the containers reads `monotonic 0 0`,
`boottime 0 0`. Containers on both daemons share one time namespace. It is not the host's
initial time namespace (the inode differs), but its offsets are zero. The lease deadlines can be compared across the two
daemons.

## X5: workspace slot as a disk image

```
install -d -m 0755 <scratch>/img <scratch>/ws
chattr +C <scratch>/img                         # on the empty directory, on btrfs
fallocate -l 256MiB <scratch>/img/slot0.img     # lsattr: C set; filefrag: 1 extent
mkfs.ext4 -q -m 0 <scratch>/img/slot0.img
mount -o loop,nodev,nosuid,noexec <scratch>/img/slot0.img <scratch>/ws
chown <tenant sub+65531>:<tenant sub+65531> <scratch>/ws; chmod 0700 <scratch>/ws
```

```
dumpe2fs: Block count 262144, Block size 1024, Reserved block count 0, Inode count 65536
df -B1:   size 241081344  used 276480  avail 236610560
statfs:   blocks=235431 bfree=235161 bavail=231065 bsize=1024
```

**Without root.** As `<tenant daemon user>`: `mount -o loop` →
`mount failed: Permission denied`; `unshare -rm mount -o loop` → the same;
`udisksctl loop-setup` → `NotAuthorizedCanObtain`. Only root can mount a slot.

**Propagation.** The slot was mounted after the tenant daemon had started.
The container still saw the ext4 filesystem (`df` shows the loop device at
241 MB; `stat -f` reports ext2/ext3), because rootlesskit runs with
`--propagation=rslave`.

**Filling it** from a container on the tenant daemon run with the job profile
(`-u 65532:65532 --read-only --cap-drop ALL --security-opt no-new-privileges
--network none`, slot at `/workspace`), writing 1 MiB at a time:

```
write stopped at 235929600 bytes: ENOSPC No space left on device
fsync ok
statvfs after: f_blocks=235431 f_bfree=4760 f_bavail=664 f_bsize=1024
```

| Measure | Value |
|---|---|
| Bytes written before `ENOSPC` | 235,929,600 (225.0 MiB) |
| Of the image file (256 MiB) | 87.9% |
| Of `df` available when empty | 99.7% |
| `df` size / available when empty, as a share of the file | 89.8% / 88.1% |
| Error seen by the application | `ENOSPC` on `write`. `posix_fallocate` of 512 MiB and a sparse 1 GiB file also got `ENOSPC`, but they ran when the filesystem was already full, so they do not show that sparse files are refused |

After the big file stopped, a small file and a `mkdir` still fit in the last
664 KiB. `f_bfree` exceeds `f_bavail` by 4,096 blocks even with `-m 0`. That
gap is ext4's own reservation, which `-m` does not control.

- **noexec:** a copied, `chmod +x` busybox failed with `Permission denied`
  (status 126).
- **Exceeding it:** `mount -o remount,exec` inside the container gives
  `permission denied`. With every capability dropped and the root filesystem
  read-only, nothing tried got past the filesystem's size: large writes,
  fallocate on a full filesystem, small files after full.

At 256 MiB, mkfs used its small-filesystem profile (1 KiB blocks, one inode per
4 KiB). A 10 GiB slot gets different defaults, so its overhead will differ. The
runner's tolerance has to be measured at the slot size actually configured.

**btrfs quotas** (read-only checks; nothing enabled):

```
btrfs qgroup show /    → ERROR: can't list qgroups: quotas not enabled
btrfs filesystem usage → device 1.02 TB, allocated 811.6 GB, used 544.2 GB, free (estimated) 454.9 GB (min 349.7 GB);
                         data single 68.7% used; metadata DUP; 9 subvolumes
```

The data filesystem is one btrfs on the host's single encrypted disk. It holds
`/`, `/home`, both daemons' data roots and the operator's other data, so
enabling quotas would start accounting across all of it. The cost of enabling
(rescan time, write latency) was not measured.

## X8: stopping a process tree

Each run started `alpine:3 sh -c` with 50 background `sleep 1000` and a child
`sh -c 'trap "" TERM; while :; do sleep 1; done'`, waited until `cgroup.procs`
listed all 53 processes, then timed from the command to the point where
`State.Running` was false **and** the container's scope directory was gone.

| Command (20 runs each) | CLI returns: median / max | Exited and cgroup gone: median / max |
|---|---|---|
| `docker stop -t 0` | 56 / 60 ms | 70 / 75 ms |
| `docker kill` | 48 / 59 ms | 62 / 73 ms |

All 40 runs had 53 processes at the start and 0 afterwards. After every run,
`pgrep -f 'sleep 1000'` across the whole host found nothing, and the scope
directory was gone. SIGKILL of the container ends every process in it under
rootless cgroup v2 here, including one that ignores SIGTERM.

## What the draft gets wrong or omits

1. **Item 4 is not needed on this host,** and facts §5.2's default does not
   hold here. The host's systemd 262 package delegates `cpu`, and the
   distribution's own drop-in adds `cpuset io`. State it as "check `cgroup.controllers`. Add the drop-in only if
   `cpu` is missing". The per-instance drop-in question is moot here.
2. **Item 5** should say where the extras come from: Docker's
   `docker-rootless-extras` tarball for the installed engine version, plus
   slirp4netns. The setup tool also needs `~/bin/docker`. Without it the tool
   stops before `systemctl --user enable` and the daemon does not survive a
   reboot. Check `systemctl --user is-enabled docker` afterwards. No `--force`
   was needed with rootful Docker running.
3. **Item 2:** `useradd -r` gives no subordinate range, so set it explicitly.
   Container UID 65532 maps to range start + **65531**. Items 6 and 7 should say
   "+65531" rather than leave the arithmetic to root.
4. **Item 6 is incomplete.** The lease bridge also needs an access entry for the
   tenant's mapped 65532 and a default ACL. The runner bridge needs a default
   ACL. In both directions the process that creates the socket must `chmod` it
   (0660) after `bind()`, because umask defeats default ACLs on sockets. That
   is a code requirement on the proxy and the runner, not only host
   preparation. Bridge parents must be traversable by both daemon users, so
   the bridges cannot sit in either home. The mode reads `drwx--x---+`
   afterwards, not 0700.
5. **"Containers and limits": the cgroup location route is wrong.**
   `/proc/<pid>/cgroup` is unreachable from the runner's namespaces, and with
   `--pid host` it is relative. Recommended: mount
   `/sys/fs/cgroup/user.slice/user-<uid>.slice/user@<uid>.service/user.slice`
   read-only into the runner and read `docker-<full id>.scope/{cpu.max,memory.max,pids.max}`.
   Also compare `memory.swap.max` with 0. This settles O1.
6. **Writable layer row:** `--storage-opt size=` is silently ignored, not
   refused. The storage driver is `overlayfs` (containerd snapshotter), not
   `overlay2`.
7. **Scratch space:** tmpfs pages stay charged after the writer is killed, so a
   job can fill its tmpfs and keep its memory at the limit. Approval and launch
   should refuse `tmp_bytes` at or above `memory_bytes`. The ceilings allow
   1 GiB of scratch, and the default memory is 512 MiB.
8. **The runner should create mounts with `--mount type=bind`.** With `-v`, a
   missing source is created by the daemon instead of being refused.
9. **Item 7, disk images:** usable space is about 88% of the file at 256 MiB.
   Either size the file above the limit or define the limit as usable space,
   and measure the tolerance at the real slot size. "Within 2%" holds against
   `df`'s free space, not against the file size. The mount units should still
   be ordered before the tenant's user manager: mounting later did propagate
   here, but the runner's mount-point check should not be the only guard
   against writing to the unlimited btrfs underneath.
10. **Operations:** `loginctl terminate-user` on the tenant user leaves its
    daemon down until linger is re-applied or the host reboots, so the runbook
    should say so. SO_PEERCRED cannot authenticate anything across the bridges,
    so the contract should not rely on it.

## Not covered

- The per-instance drop-in for `user@.service`, and how the daemon behaves with
  `cpu` undelegated. Both need a write under `/etc`.
- The cost of enabling btrfs quotas. Quotas were not enabled.
- `statfs` under a btrfs quota group. This could not be tested without quotas.
- Image overhead and tolerance at a realistic slot size (10 GiB).

## Deviation during the run

A cleanup line in the clock script was sent to both daemons, so it ran
`docker container prune -f --filter label=nonexistent` once on the node
daemon. That removes only stopped containers carrying that label. The node
daemon had no stopped containers, and none has the label. Its container IDs,
start times, restart counts, images, volumes and networks were checked straight
afterwards and at the end, and all matched the "before" record.

## State of the host afterwards

- **Kept:** `<tenant daemon user>` (system user, home on the data disk),
  subordinate UID and GID ranges of 65536 adjacent to the node user's, lingering
  on, rootless Docker 29.9.2 in `<tenant home>/bin` with a `docker` symlink to
  the system CLI, `docker.service` user unit enabled and active, `rootless` CLI
  context. The daemon is idle: 0 containers, 0 images, 0 volumes.
- **Removed:** every `x3b-` container on both daemons; the test images on the
  tenant daemon; `python:3-alpine`, pulled into the node daemon for X2 and
  removed by name (the node daemon's own `alpine:3` was there before and was
  kept); the bridge, map and workspace scratch directories; the loop mount and
  its 256 MiB image (no loop devices remain); the downloaded tarball.
- **Operator's node:** the same three containers with the same IDs, the same
  `StartedAt` and restart count 0, the same images, volumes and networks, the
  same daemon and user-manager PIDs, and the same listening ports as before.
- **Not touched:** firewall, DNS, system services, rootful Docker, sysctls,
  mount options, btrfs quotas, `/etc/systemd/system`.
