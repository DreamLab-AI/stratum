# Step 2 trial on the target host

Run on 4 December 2026 on the target host, under rootless Docker 29.9 with
Compose 5.7, from the tag `v0.1.0-alpha.2`. The three images were built on
the host from the crates on crates.io and this repository. The trial ran as
its own Compose project on its own ports and volumes, with throwaway keys,
and was removed afterwards; the images were kept.

## What was run and what happened

| Check | Result |
|---|---|
| Build `node`, `gate`, `pod` images from the tag | Built |
| Start; ports published on loopback with masquerading off | `127.0.0.1:<node port>` and `127.0.0.1:<gate port>` only |
| Claim, set the canonical origin, restart the node | `/readyz` `ready`; the launcher started the pod server once the control files existed |
| Gate connects to the controller's socket on a read-only mount | Connected once the node was claimed and restarted |
| Two tenants invited and joined through the gate (E2.1, E2.6, E2.8) | Both `active`, each with a pod URL under the canonical origin |
| Each tenant writes and reads their own pod, including a 300 kB file | Bytes match |
| Each tenant on the other's pod: get, put, rm, ls (E2.9) | 403 every time |
| A non-member on a tenant's pod | 403, "requester is not an active member" |
| Unsigned requests at the gate | 401 on pod paths; 404 on `/`, `/.pods`, `/api/v1/config` and `POST /.pods` |
| Export (E2.21) | Archive and manifest written; every resource and ACL of the owner, nothing of the other tenant |
| Backup while a tenant writes in a loop (E2.22) | Backup written with the pod archive; the writer saw one 503 and retried; writes resumed |
| Restore into fresh state and pod volumes, then `verify-restore` (E2.24) | `restored`, `verified`; tenant data byte-identical; a file written after the backup absent; the other tenant still refused; new writes accepted |
| Node stopped (E2.14) | Tenant read still served by the gate and pod server |

## The deployment's assumptions

| Assumption | Observed |
|---|---|
| Gate and node share no network | None in common |
| Pod server publishes no port and cannot be reached from the host | No published port; not reachable on either of its addresses |
| No service can open a connection out of the host | No route out from any of the four networks |
| Mounts: gate has the socket volume only, read-only; node has pod data read-only; pod has the control volume read-only (E2.18) | As stated |
| Volumes come up owned by UID 65532 | Yes. Mode is 0755, not 0700; sockets and the admin key are 0600. The volumes sit inside the rootless daemon's private data directory. |

## Corrections this run made to the guide

- Under rootless Docker the restore input must be handed to UID 65532 from
  inside a container; `sudo chown` on the host sets the wrong owner.
- `compose run` reads standard input, so in a script it needs `-T`.
- `setup` and `config apply` need `--yes` when there is no terminal.

## Not covered

`cargo auditable` data in the binaries was not inspected on the host. The
`age` binary on the host was used as installed, without checking its
signature.
