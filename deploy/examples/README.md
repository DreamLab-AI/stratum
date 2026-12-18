# Example settings

Env files, with placeholders, for the things that need host values. Nothing host-specific is written in the Compose files or the scripts:
each value is a variable. Copy a file out of the repository, fill it in, and
keep it there.

| File | Read by | Who runs it |
|---|---|---|
| [host.env.example](host.env.example) | `deploy/host/stratum-host.sh` (`check`, `prepare`, `undo`) | root, once |
| [node.env.example](node.env.example) | `docker compose -f deploy/compose.yml --env-file …` | the node daemon user |
| [tenant.env.example](tenant.env.example) | `docker compose -f deploy/tenant-compose.yml --env-file …`, with `-f deploy/tenant-compose.workspace.yml` as well on a host with workspace slots | the tenant daemon user |
| [instance.env.example](instance.env.example) | `deploy/host/stratum-instance` and, through it, `docker compose --env-file …` and `stratum-host.sh`: one file per node when a host runs more than one (`/etc/stratum/instances/<instance>.env`), in place of the three files above | root writes it; the wrapper runs each part as the right user |
| [telemetry.example.env](telemetry.example.env) | `deploy/host/stratum-telemetry.service` (`/etc/stratum/telemetry.env`) | root installs it; the operator account runs the daemon |
| [profile.example.toml](profile.example.toml) | `stratum-skills project --profile` (see [stratum-skills](../../docs/crates/stratum-skills.md)) | the workspace operator |
| [project-mounts.example.toml](project-mounts.example.toml) | `stratum-runner --project-mounts-file` (see [project mounts](../../docs/guides/project-mounts.md)): host project directories bound into named members' workspaces | root, on the host |
| [gateway.example.toml](gateway.example.toml) | `stratum-gateway` (`/etc/stratum/gateway.toml`; see [stratum-gateway](../../docs/crates/stratum-gateway.md)): model routes, members and budgets | root, on the host |
| [gateway-consent.example.toml](gateway-consent.example.toml) | `stratum-gateway` (`consent_file`): each member's consent to a remote model route | root, on the member's instruction |
| [profile.gateway.example.toml](profile.gateway.example.toml) | `stratum-skills project --profile`: optional features that point a harness at the model gateway | the workspace operator |
| [floor.example.md](floor.example.md) | `STRATUM_WORKSPACE_FLOOR_FILE` (see [deploy/README.md](../README.md#host-side)): the floor instruction file mounted read-only into workspaces | the node administrator |

The [quick start](../../docs/guides/quick-start.md) uses them in order, and
[deploy/README.md](../README.md) and [deploy/host/README.md](../host/README.md)
explain every value.

## What a run looks like

Captured from one run of the quick start on a real host, from a fresh clone,
with identifiers shortened and host details removed.

1. Host preparation checks out.

   ![Host check: items 0 to 6 pass](../../assets/setup/01-host.svg)

2. The node starts unclaimed, and `stratum setup` binds an administrator.

   ![Start and claim](../../assets/setup/02-claim.svg)

3. With the runner up on the tenant daemon, the node is ready.

   ![A ready node](../../assets/setup/03-ready.svg)

4. A tenant is invited, joins, and uses their pod.

   ![Admit a tenant](../../assets/setup/04-tenant.svg)

5. An application is approved, installed with the tenant's consent, and run.

   ![Approve, install and run an application](../../assets/setup/05-app.svg)

## Workspace slots

A node has no workspace slots until root makes them with
`deploy/host/stratum-host.sh add-slots`. That command ends by printing two
values for the tenant's env file, both commented out in
[tenant.env.example](tenant.env.example):

- `STRATUM_WORKSPACE_ROOT`: the `--workspace-root` given to the host script;
- `STRATUM_SLOTS`: the slot names, comma-separated. The host script reads a
  variable of the same name as a count, so keep the two files apart.

Then start the tenant project with both Compose files, and set the node's
`limits.workspace_bytes_per_tenant` to the `--usable-size` the slots were made
with. [deploy/README.md](../README.md#workspace-slots-3b-3) has the steps.

## Two nodes on one host

Each node needs its own Compose project name, loopback ports and bridge
directories. Set `COMPOSE_PROJECT_NAME`, `STRATUM_NODE_PORT` and
`STRATUM_GATE_PORT` in the node's env file, `COMPOSE_PROJECT_NAME` in the
tenant's, and run host preparation with `STRATUM_PROJECT` equal to the node's
project name. The client then needs `STRATUM_URL=http://127.0.0.1:<node port>`
and, for members, `STRATUM_CONNECT=127.0.0.1:<gate port>`.

## Starting on boot

Every service has `restart: unless-stopped`, so each comes back when its
Docker daemon does. Each rootless daemon comes back at boot when its user has
lingering on and the daemon's user unit is enabled:

```sh
sudo loginctl enable-linger <user>
systemctl --user enable docker        # as that user
```

Host preparation does both for the tenant daemon user.
