# Harness image and short jobs on rootless Docker

On 15 December 2026 an x86-64 Linux host built the harness image from commit `b7549ed2` with the alpha.27 deployment lock. These checks used a separate image tag and disposable containers. They did not start a session in a member's workspace.

## Building both utilities from source (#59)

The staged context contained the four coding harnesses and the two monitoring tools. Neither Stratum utility was staged as a binary.

```sh
deploy/workspace-bundle.sh /tmp/ws-ctx - -
docker build -f deploy/Dockerfile.workspace.harnesses -t stratum-workspace:verify-b7549ed2 /tmp/ws-ctx
```

The bridge stage compiled `stratum-sessions` and `stratum-ws-bridge` (the latter from the `stratum-egress` crate) from source with the deployment lock. The build checked for the Cargo dependency section in both `stratum-sessions` and `stratum-ws-bridge`. The final check, with networking disabled, reported `check-binaries-load: ok: 8 binaries load`. Docker exported and unpacked the image successfully.

The build used tools from the existing Nix environment. It leaves the plain-host packaging question in #47 open.

## How long the cgroup stays readable (#129)

The daemon reported the systemd driver and cgroup v2. Each probe used a fresh container with no network, a read-only root, all capabilities dropped and no new privileges. The limits were half a CPU, 128 MiB memory, no swap and 32 processes. The probe looked for the systemd scope by full container ID after create, immediately after the Docker CLI returned from start and after wait.

| Command | Runs | After create | After start | After wait | Exit status |
| --- | ---: | --- | --- | --- | --- |
| `/usr/bin/sleep 2` | 1 | absent | all four limits readable | absent | 0 |
| `/usr/bin/true` | 5 | absent | absent in all five runs | absent | 0 |

For the control, `cpu.max` was `50000 100000`, `memory.max` was `134217728`, `memory.swap.max` was `0` and `pids.max` was `32`.

Reading the scope before start would fail on this daemon. A zero exit code alone cannot show which limits the kernel applied. The runner therefore continues to require a successful read. The CLI probe establishes the lifetime of the scope on this host. It does not measure how often the runner, which calls the engine API directly, loses the race or exercise the controller's retry path.
