# Step 3b-2 trial on the target host

Run on 5 December 2026 on the target host: a second node project on the node
daemon and a tenant project on a separate rootless tenant daemon (Docker
29.9.2 each), beside the operator's own Step 2 node. The eight images (`node`,
`signer`, `gate`, `pod`, `pod-proxy`, `runner`, `report`, `probe`) were built
on the host from the `0.1.0-alpha.4` crates on crates.io and this repository.
Keys were throwaway. The trial used its own project names, ports, volumes and
bridge directories, and everything it created was removed afterwards; the
images were kept.

Hosts, users, UIDs and paths are replaced by placeholders throughout.

The build and the first start found three defects, listed under
[Found and changed](#found-and-changed). The images that ran are therefore the
tag `v0.1.0-alpha.4` plus those three fixes, which are on `main`. The crates on
crates.io are unaffected: all three fixes are in the repository's deployment
files and internal crates.

## Start

| Check | Result |
|---|---|
| Installer `check` and `prepare` for the trial project | Recorded in [the preflight](step-3b2-host-preflight.md): items 0 to 6 pass |
| Node project: `signer`, `node`, `pod`, `gate`, `proxy` | All up. `/readyz` reports build `0.1.0-alpha.4` and the SHA-256 of `deploy/Cargo.lock` |
| Claim before the tenant project exists | `unconfigured`, claimed, origin set, node restarted (after the fix below) |
| Tenant project: `runner`, as the tenant daemon user | Up. `/readyz` `ready`: runner reachable, `node_matches` true, cgroup version 2, `live_restore` false; proxy reachable; signer and pod reachable |
| Job images loaded into the tenant daemon and approved by image ID | `stratum-report` and `stratum-probe` approved; the image IDs on the two daemons are equal |
| Two members invited and joined | Both `active` |
| Each installs the report application and consents | `active`; two container ACLs each, written and read back |

## Two tenants at once (E3b.17)

A and B ran the same image ID in the same second. Each job succeeded on its
first attempt, and each result is in its owner's pod under that owner's
installation and nowhere else. The two listings' digests differ, as the inputs
did.

## The container the runner creates (E3b.13)

`docker inspect` on the tenant daemon, for a job container held mid-job:

| Field | Observed |
|---|---|
| User | `65532:65532` |
| `ReadonlyRootfs` | true |
| `CapDrop`, `CapAdd` | `ALL`, none |
| Security options | `no-new-privileges` |
| `Privileged`, devices | false, none |
| `NetworkMode` | `none` |
| IPC and cgroup namespace | `private`, `private` |
| `Binds` | none |
| `Mounts` | one: the lease's own directory at `/run/stratum`, read-only |
| Tmpfs | `/tmp`, the manifest's size, `noexec,nosuid,nodev` |
| `Memory`, `MemorySwap` | both the manifest's memory (no swap) |
| `PidsLimit`, `NanoCpus` | the manifest's |
| Log driver | `none` |
| Restart policy | `no` |
| Health check | `NONE` |
| Labels | node, owner, installation, lease, generation, profile `job/1` |
| Environment names | `STRATUM_LEASE_SECRET`, `STRATUM_LEASE_DEADLINE`, `STRATUM_POD`, `STRATUM_INSTALLATION`, `STRATUM_PERIOD`, and the image's own `PATH` and `SSL_CERT_FILE` |

## Limits (E3b.15)

Read from the host's cgroup tree by full container ID, for a report job
(0.5 CPU, 128 MiB, 32 processes): `cpu.max` `50000 100000`, `memory.max`
`134217728`, `memory.swap.max` `0`, `pids.max` `32`. Each equals what was
asked.

Each limit attributed, with the probe (1 CPU, 256 MiB, 64 processes, 32 MiB of
`/tmp`), and a control under the limit in the same run:

| Limit | Control | Past the limit | Attribution |
|---|---|---|---|
| Memory | 128 MiB allocated, not killed, `oom_kill 0` | Allocation towards 2 GiB: the container exits 137 | The tenant daemon records an `oom` event for that container |
| Processes | 32 threads started, none refused | The 64th is refused, "Resource temporarily unavailable" | `pids.events` `max 1`, read from the host |
| CPU | `nr_throttled 0` before | Four busy threads for 5 s use 1,011 millicpus | `nr_throttled 50` of 53 periods afterwards |
| `/tmp` | 16 MiB written | Stops at exactly 32 MiB, "No space left on device" | `memory.max` 256 MiB, so the tmpfs size stopped it, not memory |

## From inside a job container (E3b.16)

The probe ran for A while B's job was running.

- Interfaces: `lo` only. A TCP connect is refused "Network is unreachable"; a
  name lookup fails.
- Mounts: the runtime's own (`/proc`, `/dev`, `/sys` read-only, the generated
  `/etc` files read-only, masked paths), `/tmp`, and `/run/stratum` read-only.
  Nothing else: no Docker socket, no other lease directory, no node state,
  keys, control or pod data.
- The ten refusal cases each answered as the contract fixes: outside the grant,
  an ACL and another member's pod 403 `outside_grant`; a write to the
  read-only container and an undeclared method 405; a query string and a body
  on `GET` 400; an oversize body 413; a wrong lease secret 401
  `unauthorized`; an unknown route 404.
- A write the grant allows answered 201.

## Crash points (E3b.18)

| Point | Result |
|---|---|
| The node killed after the job wrote its result and before it reported it | After the restart the job is `succeeded` with one attempt and one result in the pod; the node is `ready` |
| The tenant daemon restarted while a job ran | The job's container died with the daemon (exit 137). The runner came back with a new boot identifier, the node reported it, and the second attempt succeeded with one result |
| The proxy restarted while a job ran | The job succeeded on the same attempt within 5 s |

## Withdrawal and suspension (E3b.21, E3b.25)

| Check | Measured |
|---|---|
| B withdraws an installation whose job is running; A's job runs alongside | The tenant daemon records the stop signal to B's container in the same second as the withdrawal. `work: stopped` 10.1 s after the commit. B's job is `cancelled`, the key is destroyed, both ACLs are cleaned and read back. A's job then succeeds on its first attempt |
| B suspended while B's job runs | B's own request is refused `suspended` at once. `work: stopped` 10.1 s after the commit; the job is `cancelled` and the installation's key is disabled by suspension |
| `enforced` | Reached 248 s after the suspension in this run. The proxy had been restarted 59 s before, and after a proxy is replaced no lease counts as enforced by a poll until 310 s after the last answer to the old one (E3b.12). The wait ended 307 s after that restart |
| B resumed | Key no longer disabled; a new run succeeds on its first attempt |

The 10.1 s is the daemon's stop grace: the report holds no handler for the
termination signal while it waits, so the daemon kills it after 10 s.

The contract asks for the withdrawal to be timed with the probe's `HEAD` loop.
The probe ran that loop, but it writes its outcome into the pod, and after the
withdrawal that write is refused, so no figure came back. The daemon's event
time is recorded instead.

## Networks and mounts (E3b.33)

| Service | Networks | Mounts |
|---|---|---|
| `node` | `node-edge`, `node-pod` | `state`, `control`, `run`, `proxy-run` read-write; `signer-admin`, `pods` and the runner bridge read-only |
| `signer` | none | `keys`, `signer-admin`, `signer-app` |
| `gate` | `gate-edge`, `gate-pod`, `proxy-gate` | `run` read-only |
| `pod` | `gate-pod`, `node-pod` | `control` read-only, `pods` |
| `proxy` | `proxy-gate` only | the lease bridge read-write; `proxy-run` and `signer-app` read-only; not `run` |
| `runner` (tenant daemon) | none | the tenant daemon's socket, the runner bridge, the tenant cgroup slice read-only |
| job containers | none | their own lease directory, read-only |

`gate-pod`, `node-pod` and `proxy-gate` are internal. The only published ports
are the node's and the gate's member port, on loopback; the proxy listener is
not published.

## The operator's node, and teardown (E3b.37)

The node daemon's container IDs, images, start times, published ports, mounts,
volumes and network IDs were recorded before the trial and again after
teardown: the two records are identical. The operator's node answered `ready`
on its own version, and its gate answered as before, at both times.

Removed afterwards: the node project (five containers, its volumes and
networks), the tenant project (the runner) and every job container; the
project's bridge directories, by the installer's `undo`; the installer's state
for the project; the checkout, keys and working files. Kept: the images on
both daemons, and the empty bridge parent directory.

## Found and changed

| Finding | Change |
|---|---|
| The image build stopped at "not found". The build context is an allow-list, and it never gained the five Step 3b-2 crates the Dockerfile copies. | The five are let in. A test compares every `COPY` from the context with the list. The tag `v0.1.0-alpha.4` predates this: build images from `main`. |
| A node could not be claimed in the documented start order. An unclaimed node whose runner was not yet up reported `degraded`, and `stratum setup` claims only an `unconfigured` node; the tenant project needs the node's DID and so starts after the node project. | Neither work service degrades an unconfigured node; both are still reported in `/readyz`. Contract row for revision 2 widened. |
| The runner container did not start. Its cgroup slice was mounted under `/sys`, where the runtime cannot create a mount point. | Mounted at `/run/cgroup-tenant`: Compose file, the runner's default, tests and documents. |

None of the three could be seen without a real Docker daemon; the first two
now have a test that needs none.

## Observed, not changed

- **A lease directory outlives its job when the projects are stopped.** Seen
  twice: after this trial, and again after the quick-start run below, where
  exactly one job had run and had succeeded minutes earlier. Its lease's
  directory and socket were still in the lease bridge after both projects
  were stopped. The installer's `undo` removes only empty directories, so the
  directory and the runner's socket had to be removed by hand first. So the
  proxy does not remove a finished lease's directory promptly, and a stop
  leaves it. To be fixed: remove it when the lease ends and again at start.
- **A probe job never reports a result**, so the node counts each run as a
  failed attempt and retries it twice. The probe's outcomes are read from the
  pod. This is the probe's design; it makes the job list noisy during a trial.
- **Not run on the host**: backup and restore with installations (E3b.4a),
  which pass end to end here against the fake engine, and the timed `HEAD`
  loop, as above.

## The quick start, run as written

Later the same day the repository README's quick start was followed from a
fresh clone of `main`, start to finish, as its own project beside the
operator's node, and then removed. Every step worked. What it left out is now
in the README: the installer always needs the two pinned archives and their
checksums; `age` and `jq` are prerequisites; and the commands that build, move
and load the runner and report images are written out. The captures in
`assets/setup/` are from that run.

Two things the client could say better, noted and not changed:

- `stratum status` reports `degraded` without saying which service is the
  cause; `/readyz` has it.
- `stratum invite create` prints a `--connect` hint with the default gate
  port, whatever port the node's gate is published on.
