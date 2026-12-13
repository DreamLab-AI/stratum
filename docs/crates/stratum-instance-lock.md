# stratum-instance-lock

The advisory lock that keeps one host service per Unix socket, and the exit status a refused start returns. Internal to the node: it is not published to crates.io (`publish = false`). `stratum-memory`, `stratum-egress-proxy`, `stratum-sidecar-relay` and `stratum-gateway` use it. `stratum-hub` has its own copy of the same rule (`<socket_dir>/.hub.lock`); it is not moved here because the hub is a published crate and cannot depend on an unpublished one.

## The rule

1. `InstanceLock::acquire(path)` (or `acquire_or_exit`) takes an exclusive, non-blocking `flock` on a lock file **before any socket path is created, replaced or removed**.
2. A service removes a socket file only while it holds the lock, on its exit path included: the lock value lives until after the removal.
3. When another process holds the lock the start is refused with the message `refusing to start: <lock file> is held: the service is already served by another process` on standard error and the exit status **75** (`EXIT_ALREADY_SERVED`, sysexits `EX_TEMPFAIL`). Nothing has been removed. Every other start-up failure keeps status 1.

Why a lock and not a connect test: a process without `CAP_DAC_OVERRIDE` cannot connect to a socket another user owns, so a live socket looks dead. The kernel drops a `flock` when its holder exits however it exits, so a crash leaves nothing to clear. A lock file with no holder is stale and never blocks a restart; it is not removed, so two starts cannot lock different files of one name.

## The lock file

Created mode **0600**, empty, by the user the service runs as. It is opened without following a symlink and checked through the open descriptor: a regular file owned by root or the service's user, closed to group and others, or the start fails with a message naming the file (so another account cannot hold it and block every restart). In a directory owned by an unprivileged account with a service running as root, root creates it (owner root, 0600): the directory's owner cannot lock it, read it or write to it, and the socket's own mode and owner are not touched by any of this. A service that runs without `CAP_DAC_OVERRIDE` in a directory it does not own and cannot write cannot create the file and fails with a permission error naming it; create the file once, as the service's user, or give the service a directory it owns.

`flock` is local to one host. A process of the previous release does not take the lock, so an old and a new process can overlap for the moment of a restart; `systemctl restart` stops the old one before it starts the new one, so it does not.

| Service | Lock file | Covers |
|---|---|---|
| `stratum-memory` | `<socket>.lock`, and `<grant socket>.lock` when `--grant-socket` is given | Each socket; the lock is taken before the database is opened |
| `stratum-egress-proxy` | `<socket>.lock` | The socket |
| `stratum-sidecar-relay` | `<socket_dir>/.sidecar-relay.lock` | Every sidecar socket in the directory (one lock, as the hub does) |
| `stratum-gateway` | `<socket_dir>/.gateway.lock`, `<state_dir>/gateway.lock` | As before; the code is now this crate's |

The gateway still exits 1 on a held lock (as recorded at alpha.18); the three services above exit 75.

## Tests

`cargo test -p stratum-instance-lock` (a second lock is refused and freed on drop, a stale file is taken, mode 0600, a symlink or an open file is refused). Process level: `crates/stratum-egress/tests/single_instance.rs` (proxy and relay: a second instance exits 75, the socket's inode is unchanged, the first still answers, a SIGKILLed instance's stale lock file and socket do not block a restart) and `crates/stratum-memory/tests/single_instance.rs` (a held lock beside a live listener stands for the running instance, because a first `stratum-memory` needs a database).
