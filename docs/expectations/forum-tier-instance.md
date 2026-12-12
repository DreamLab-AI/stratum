# Forum tier expectations: instance file and wrapper (slice S3)

The part of the forum-tier contract that covers a second node on the same host: one instance file per node, run through `deploy/host/stratum-instance`. Release: `0.1.0-alpha.14`. Operator guide: [deploy/host/README.md, "Several nodes on one host"](../../deploy/host/README.md#several-nodes-on-one-host-stratum-instance).

## Status

Revision 2 (9 December 2026): after the first host run, `STRATUM_HOST_PROJECT` and `STRATUM_TENANT_RELEASE_DIR` for a node that predates the wrapper, the exit status passed through, and FT54's guard on the caller's Compose arguments. Revision 1 was written with the build of slice S3. Cases FT47 to FT54 are checked by `deploy/host/tests/stratum-instance-test.sh`, which the `deploy-scripts` CI job runs. The test runs the wrapper against fixture instance files. A stub `runuser` and `getent` record each command instead of running it, and a stub `stratum-host.sh` sits in a throwaway release directory. It needs no root, no Docker daemon and no real user. FT47's `docker compose config` half, and FT54's check against Compose's real output, need the Compose plugin and run only with `STRATUM_INSTANCE_TEST_COMPOSE=1`, which CI sets. The first host run (revision 2) used the wrapper on a real node; the cases below are the wrapper's own and are checked by that test, not by a host run of their own.

An **instance file** is `/etc/stratum/instances/<instance>.env`. Tests move the directory with `STRATUM_INSTANCE_DIR`.

## Cases

| # | Expectation | Checked by |
|---|---|---|
| FT47 | `deploy/examples/instance.env.example` lists every variable in the design's table, each with an example value. `docker compose -f deploy/compose.yml --env-file <it> config` resolves with no unset-variable error, and so does the same command for `deploy/tenant-compose.yml` with the workspace and defaults overrides. | deploy |
| FT48 | `stratum-instance check` exits 0 for two instance files that differ in every listed value. | deploy |
| FT49 | Refusal: `stratum-instance check` exits 1, naming both files and the value, when two instance files share any of: a gate port, a node port (also one file's node port as the other's gate port), a project, a tenant project, a host project (`STRATUM_HOST_PROJECT`, default `STRATUM_PROJECT`), a bridge directory, a state directory, a slot directory, a workspace root or a public origin. Directories are also refused when one lies inside the other. | deploy |
| FT50 | Refusal: two instance files sharing a tenant user are refused unless both set `STRATUM_SHARE_TENANT_DAEMON=yes`. One file's tenant user is also refused as the other's node user. | deploy |
| FT51 | Refusal: `check` refuses a port outside 1024 to 65535, a non-numeric port, and a port with a leading zero or an address in it. | deploy |
| FT52 | `stratum-instance forum node up -d` runs `check` first, then, as the node user, `docker compose -p <STRATUM_PROJECT> -f <release>/deploy/compose.yml`, each listed override in order, and `--env-file` naming the instance file. It runs this with an empty environment, after a `config` pass. If `check` fails, it runs nothing. | deploy |
| FT53 | `stratum-instance forum tenant up -d` runs the tenant project as the tenant user, with `-p <STRATUM_TENANT_PROJECT>`, `-f <STRATUM_TENANT_RELEASE_DIR>/deploy/tenant-compose.yml` and its overrides (`STRATUM_TENANT_RELEASE_DIR` defaults to `STRATUM_RELEASE_DIR`). `stratum-instance forum host add-slots` passes `--slots <STRATUM_SLOT_COUNT>`, `--project <STRATUM_HOST_PROJECT>` (default `STRATUM_PROJECT`) and `--state-dir <STRATUM_STATE_DIR>` to `stratum-host.sh`. It never passes the caller's `STRATUM_SLOTS` or `STRATUM_STATE_DIR`, and it refuses those options on its command line. A passed-through Compose or host command's exit status is the wrapper's, unchanged, with no message of the wrapper's own. | deploy |
| FT54 | The repository's Compose files publish exactly two ports, both with the `127.0.0.1:` prefix. No instance value can publish on another address: a port value holding an address is refused by FT51. Before any command that starts containers, the wrapper refuses a resolved configuration with a port off `127.0.0.1` or `network_mode: host`, whatever an override says. That check cannot be skipped: the wrapper refuses an option before the Compose subcommand, a caller-supplied `-f`/`--file`, `-p`/`--project-name`, `--env-file`, `--profile` or `--project-directory` anywhere, and a `run --publish` not on `127.0.0.1`. | deploy, review |

## Where this differs from the design

- `STRATUM_PUBLIC_ORIGIN` is compared between instance files only. The design compared it with `node.canonical_origin` through `/readyz`, but `/readyz` does not report the canonical origin, so the wrapper cannot read it.
- Some instance-file variables are not in the design's table:
  - `STRATUM_TENANT_HOME` is needed to create the new tenant user;
  - `STRATUM_NODE_DOCKER_SOCKET` is optional, for a node daemon whose socket is not `/run/user/<uid>/docker.sock`;
  - `STRATUM_SHARE_TENANT_DAEMON` was already named in the design's text;
  - `STRATUM_HOST_PROJECT` (default `STRATUM_PROJECT`) and `STRATUM_TENANT_RELEASE_DIR` (default `STRATUM_RELEASE_DIR`) describe a node set up before the wrapper, whose `stratum-host.sh --project` is not its Compose project or whose tenant project runs from another release. The bridge rule and the host-project clash check use the host project.
- Directory clashes include nesting, and the wrapper checks that each bridge is at `<parent>/<host project>/{runner,lease}`.
- The wrapper restricts the caller's Compose arguments (FT54), which the design did not mention.
- The wrapper finds `stratum-host.sh` in the instance's release directory, so the host script and the Compose files always come from the same release.
