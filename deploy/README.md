# Running Stratum in containers

See also the optional [private GPU sandbox and Loom model routes](gcpu/README.md) for a GPU host.

Two Compose projects on two Docker daemons:

- **The node project** (`deploy/compose.yml`, on the node's daemon): five long-running services (`node`, `signer`, `gate`, `pod`, `proxy`) and four profile-gated one-off services (`restore`, `purge`, `signer-recipients`, `keymove`).
- **The tenant project** (`deploy/tenant-compose.yml`, on the tenant daemon, a rootless Docker of its own user): one service, `runner`, which starts every job container. See [The tenant project](#the-tenant-project-3b-2). On a host with workspace slots it is started with one more file, `deploy/tenant-compose.workspace.yml`: see [Workspace slots](#workspace-slots-3b-3).

Only the host it runs on can reach the node's own listeners: the gate's member port and the administrative API are published on the host's loopback address, and each listener is bound on one network of its container, not on every network (the administrator listener on `node-edge`, so the pod server on `node-pod` cannot reach it). The public name and its TLS are served by a tunnel or reverse proxy in front of the gate; the client opens TLS 1.3 to that name (see the [public origin contract](../docs/expectations/public-origin.md)).

All commands run from the repository root. `stratum` is the client: install it with `cargo install stratum-node-cli --version 0.1.0-alpha.31 --locked`, or copy it out of the node image (see [Claim the node](#claim-the-node)).

## What runs

| Service | Image | Holds | Reachable at |
|---|---|---|---|
| `node` | `stratum-node` (`stratumd`, `stratum-signer` for `keymove`, `stratum`) | The state volume (store, bootstrap token, backups — no private keys). The control directory (pod admin key). Read-only access to `signer-admin` and `pods`. | `127.0.0.1:7460` on the host: the administrator API and setup page. Two Unix sockets in `run`, for the gate. |
| `signer` | `stratum-signer` (`stratum-signer` alone) | The `keys` volume (version 2 keystore: node key, application keys, export recipients) and the `secrets` volume (the signer's own post-quantum `age` identity and the members' secrets; no other service mounts it). Creates `signer-admin.sock` and `signer-app.sock`. | No network (`network_mode: none`); Unix sockets only. |
| `gate` | `stratum-gate` | Nothing durable: no key, no database, no state. Mounts only `run` read-only. | `127.0.0.1:7461` on the host (members), the listener bound to the gate's `gate-edge` address alone through the alias `gate-member-listener`; and port 7462 on internal `proxy-gate` only (applications; not published), bound to the gate's address on that network through the alias `gate-proxy-listener`. |
| `pod` | `stratum-pod` (`stratum-pod-launch`, `solid-pod-rs-server` 0.5.0-alpha.30) | The pod data volume. Read-only access to the control directory. | Port 3000 on `gate-pod` and `node-pod` only. Nothing is published, and neither network has a route out. |
| `proxy` (3b-2) | `stratum-pod-proxy` (`stratum-pod-proxy` alone, no `VOLUME`) | Nothing durable. Read-only access to `signer-app` (it asks the signer to sign) and `proxy-run` (the controller's `proxy.sock`). The lease bridge, read-write: one directory and socket per lease. | `proxy-gate` only, as a client of the gate's proxy listener. It does not mount `run`, so it cannot reach `gate.sock`. |
| `runner` (3b-2, tenant project) | `stratum-runner` | Nothing durable. The tenant daemon's socket, the runner bridge (read-write) and the tenant user manager's container slice of the cgroup tree (read-only). Runs as container UID 0, which is the tenant daemon user on the host. | No network (`network_mode: none`); `runner.sock` in the runner bridge only. |
| `restore` | `stratum-node` | Runs `stratumd restore` once, with no network, installing `state`, `keys` and `pods`. Behind the `restore` profile. | — |
| `purge` | `stratum-node` | Runs `stratumd purge` once, with no network, to delete one removed member's pod data. Behind the `purge` profile. | — |
| `signer-recipients` | `stratum-signer` | Runs `stratum-signer recipients` once, with no network, mounting only `keys`. Behind the `signer-recipients` profile. | — |
| `keymove` | `stratum-node` | Runs `stratum-signer keymove` once, with no network, migrating a Step 3a v1 `node-key` from `state` to `keys`. Behind the `keymove` profile. | — |

The pod container's entrypoint, `stratum-pod-launch`, waits until the node has written the canonical origin and the pod admin key into the control directory. It then replaces itself with the pod server, under eight fixed environment variables and no arguments. The pod service therefore has no `environment:`, and anything put there would be discarded.

Every node-project service runs as UID and GID 65532, with a read-only root filesystem, every capability dropped and `no-new-privileges`. `/tmp` is a tmpfs. The runner is hardened the same way, but runs as container UID 0 (the tenant daemon's socket admits no other identity) and has no tmpfs. All images pin their base by digest. Every stage that installs Debian packages reads them from `snapshot.debian.org` at the one timestamp `DEBIAN_SNAPSHOT` set at the top of each Dockerfile, never from the live mirrors, so a build host needs to reach `snapshot.debian.org` (or a mirror of it); move the timestamp together with the base images, to a time no earlier than theirs.

### Volumes

| Volume | Mount point | `node` | `signer` | `gate` | `pod` | `restore` | `purge` | `signer-recipients` | `keymove` |
|---|---|---|---|---|---|---|---|---|---|
| `state` | `/var/lib/stratum` (state directory `/var/lib/stratum/state`, backups and archives `/var/lib/stratum/backups`) | read-write | — | — | — | read-write | read-write | — | read-write |
| `keys` | `/keys` (version 2 keystore, export `recipients`) | — | read-write | — | — | read-write | — | read-write | read-write |
| `secrets` (Step 4f) | `/secrets` (`identity`, one directory of records per application key) | — | read-write | — | — | — | — | — | — |
| `signer-admin` | `/run/signer-admin` (`signer-admin.sock`) | read-only | read-write | — | — | — | — | — | — |
| `signer-app` | `/run/signer-app` (`signer-app.sock`) | — | read-write | — | — | — | — | — | — |
| `run` | `/var/lib/stratum-run` (`tenant.sock`, `gate.sock`) | read-write | — | read-only | — | — | — | — | — |
| `control` | `/var/lib/stratum-control` (`canonical-origin`, `admin-key`) | read-write | — | — | read-only | — | — | — | — |
| `pods` | `/var/lib/stratum-pods` (the pod server's data root) | read-only | — | — | read-write | read-write | read-write | — | — |
| `proxy-run` (3b-2) | `/run/proxy` (`proxy.sock`) | read-write | — | — | — | — | — | — | — |

With `compose.egress.yml`, `egress-run` at `/run/egress` (`egress.sock`) is read-write on `node` and read-only on `egress-jobs`; both images carry the mount point.

The proxy mounts `signer-app` and `proxy-run`, both read-only, and no other volume. Two host directories are bind-mounted (3b-2), each a long-form bind with `create_host_path: false`, so a missing directory stops the container instead of being created empty:

| Bind | Variable | Host path | Mounted by |
|---|---|---|---|
| Runner bridge | `STRATUM_RUNNER_BRIDGE` | `<bridge-parent>/<project>/runner` | `node` at `/run/runner`, read-only; `runner` (tenant project) read-write |
| Lease bridge | `STRATUM_LEASE_BRIDGE` | `<bridge-parent>/<project>/lease` | `proxy` at `/run/leases`, read-write; each job container mounts only its own `<lease>/` (the runner does this) |

No other service mounts either, and the node never mounts the lease bridge.

`serve`, `restore` and `purge` take one exclusive lock, a file beside the state directory in the root of the `state` volume (`/var/lib/stratum/.state.lock`). None of the three starts while another holds it, which is why each mounts the volume at `/var/lib/stratum` and not the state directory itself. The lock is created by UID 65532, so a `state` volume made some other way (a bind mount, say) must have its root owned by 65532.

Each image contains its mount points, empty and owned by 65532. They are meant to be mode `0700`; **the `0.1.0-alpha.19` images carry them at mode `0755`**, and the `0.1.0-alpha.20` images are built with `--chmod=0700`, because the `COPY` that puts them in each image did not set the mode (the `Dockerfile` now does, with `--chmod=0700`; [finding](../docs/evidence/step-4f/alpha19-host-run.md#findings)). A new named volume takes that owner and mode the first time it is mounted, so first start needs no ownership fix. **A volume that already holds files keeps its mode**, whatever the image says (for an empty existing volume, Docker changed the owner at first use in the alpha.19 upgrade run, and neither it nor the mode of an existing volume was measured with the fixed images), so a node installed before the fix keeps 0755 on its volumes until the operator runs `chmod 0700` on each volume's root from a container as that volume's user, or recreates the volume (which, for `keys`, `secrets`, `state` and `pods`, loses what it holds: do not do that without a backup and a restore). **Measured on 11 December 2026 on the same rootless host:** the `node` and `egress-jobs` targets built from the fixed `Dockerfile` listed every mount point of the `node` image and `/run/egress` of `egress-jobs` as mode 0700 owned by 65532, and a new named volume first mounted by the fixed `egress-jobs` image came up `65532:65532`, mode 700; the images and the volume were then removed. Only those two targets were built and no node was run from the fixed images, so that a service starts and binds its sockets on 0700 volumes created by the fixed image has not been run on a host.

The node image declares `VOLUME /var/lib/stratum`, as in Step 1, and every service built from it (`node`, `restore`, `purge`, `keymove`) mounts `state` there. The signer and `signer-recipients` use their own image, `stratum-signer`, which declares no volume: on the node image Docker would add an anonymous, writable volume at `/var/lib/stratum` to the signer, beyond its three mounts, and Compose cannot take away a volume an image declares. `cargo test -p stratum-e2e compose` checks every service's mounts against this table, in either Compose form, and fails on any volume an image declares that its service does not mount.

There is no `depends_on`. The gate retries the node's socket, the launcher waits for the control files, and the node retries the pod server. Stopping the node alone leaves pod traffic running for the directory lease (five minutes).

The node needs two things Compose cannot order for it:

- **A live signer.** On its first start `stratumd` takes the node DID from the signer, and exits with `signer unavailable at boot` if `signer-admin.sock` does not answer; `restart: unless-stopped` starts it again until the signer is up. Once the store names the node, `stratumd` starts and keeps running without the signer and reports it: `stratum status` exits 4, `degraded`, with `signer.reachable` false, until the signer answers. A `depends_on` would order the first start, but it would tie the node's lifecycle to the signer's (Compose may stop or restart a dependent with the service it depends on), and the node must stay up while the signer is down, so it is not used. The signer has no health check: its image has no shell and `stratum-signer` has no probe command, so watch `stratum status` instead.
- **A finished `keymove`.** `stratumd` exits with `legacy key material still present in state directory: <names>` while key material is at the top of `state` (a version 1 `node-key`, any `.node-key.tmp-*` file, or any other file that begins as a keystore does), and keeps restarting until `keymove` has run. `keymove` itself refuses, changing nothing, when `state` holds a key under any other name; move that copy out and run it again. `keymove` is behind its profile, so `up` never runs it: every upgrade from Step 1, 2 or 3a runs it by hand, with the node and the signer stopped, as below. A fresh deployment has no `node-key` in `state` and needs no `keymove`.

`docker compose -f deploy/compose.yml logs node` shows either refusal. Neither starts the node with the wrong key: both fail closed.

### ARM64 (aarch64) status

The workspace builds and passes its test suite in CI on a native arm64 Linux runner (the `aarch64` job), the host scripts' tests pass there, and the node-project images (`deploy/Dockerfile`, all twelve targets) build for `linux/arm64`. **No node has been run on an arm64 host**, so arm64 is best-effort until someone does that. Three things are not covered:

- The workspace images are not built on arm64 in CI. `Dockerfile.workspace.harnesses` stages Nix closures from an x86-64 build host and stays x86-64 only.
- The static host binaries (`stratum-relay`, `stratum-hub` and the workspace bundle tools) are built with `--target aarch64-unknown-linux-musl` on an arm64 host. That musl build is not run in CI on either architecture.
- Operator-supplied files are per architecture: the rootless Docker extras archive and `slirp4netns` must be the arm64 builds, each with the SHA-256 for that file.

### How the images are built

When the controller in a checkout needs library changes made after the last release, use `--build-arg STRATUM_LIBRARIES=source` on workspace image builds. At `0.1.0-alpha.29` the published libraries match the source, so the default build is enough for [sidecars](../docs/guides/pod-applications.md). The development option keeps the pinned third-party dependency graph, and the bundled CLI stays on the release version. The following list describes the default release build.

- `stratum-node-core` and `stratum-node-config` come from crates.io, pinned by checksum in `deploy/Cargo.lock`. The internal crates come from this repository; `deploy/registry-workspace.sh` builds the workspace that joins the two.
- `stratum` is installed from crates.io with its own lock file, and its archive is checked against `deploy/stratum-node-cli.sha256`.
- The pod server's archive is downloaded from crates.io and checked against `deploy/solid-pod-rs-server.sha256` before it is unpacked. It is then built with the lock file it ships and its default features.
- Every binary is built with `cargo-auditable` (version pinned, archive checked against `deploy/cargo-auditable.sha256`). The build fails if any binary lacks the embedded dependency list. `cargo audit bin <binary>` reads it.
- `/readyz` reports `build`: the workspace version and the SHA-256 of `deploy/Cargo.lock`. Compare it with `sha256sum deploy/Cargo.lock`.

### Pods-only profile

A node that runs only pods: `node`, `signer`, `gate` and `pod`, with no jobs, applications, sessions or workspaces. It needs no tenant daemon, no tenant account, no bridge directories and no `proxy`. It is `deploy/compose.yml` with the overlay `deploy/compose.pods-only.yml` layered on it:

```sh
# in the instance file (deploy/examples/instance.env.example)
STRATUM_NODE_OVERRIDES=compose.pods-only.yml
```

What the overlay removes: from `node`, the `--runner-socket` and `--proxy-socket-dir` flags, the runner bridge bind (`/run/runner`) and the `proxy-run` volume; from `gate`, the proxy listener and the `proxy-gate` network; and the `proxy` service itself, which it puts behind a profile that nothing starts. It adds nothing: no port, network, volume or service. It replaces lists with the `!override` tag, which needs Docker Compose 2.24.4 or later; an older plugin would merge the lists and leave the work plane in. The overlay is the whole profile: do not layer `compose.egress.yml` (it sets `STRATUM_EGRESS_SOCKET_DIR`, which the node refuses without the work flags, and adds a service with a way out) or `compose.federation.yml` (it replaces the node's whole `command`, so the work flags come back or the federation flag is lost, depending on the order) on it. The guided flow refuses both, and it reads the resolved configuration as the node account before building, refusing any piece of the work plane that another overlay or an old Compose leaves in.

Why the node needs nothing else: `stratumd` started without the two work flags runs without a work plane. `readiness_work::respond` answers `/readyz` exactly as before, with no `runner` or `proxy` member, so the missing runner cannot degrade it (read in `crates/stratum-controller`, with the Step 2 readiness tests, which start a node without the flags; this combination was **not run on a host**). The gate's proxy listener is optional.

What it does not change, and the instance file still needs: `stratum-instance` requires `STRATUM_TENANT_USER`, `STRATUM_TENANT_PROJECT`, `STRATUM_RUNNER_BRIDGE` and `STRATUM_LEASE_BRIDGE` in every instance file, and `compose.yml` still reads the two bridge variables, so a pods-only file keeps those lines as placeholders that nothing creates or mounts. A host prepared with `stratum-host.sh prepare` for a pods-only node gets a tenant account and bridges it does not use, because the script has no node-only mode: the guided flow therefore skips host preparation for this profile. Do not name the overlay on a node that runs jobs.

A work command on a pods-only node gets the node's existing refusal; the client does not yet add a line saying the node runs the pods-only profile.

### Systemscape graphics

Both x86-64 workspace images pin the static Systemscape 0.6.0 release by
SHA-256. Workhorse installs it outside the Nix toolchain. The slim bundle
needs curl and GitHub release access unless you supply `SYSTEMSCAPE_BIN`
or a local `SYSTEMSCAPE_SHA256` pin. Set both to use a verified offline copy.
The three monitor tabs request TGK on first focus. The terminal needs Kitty
graphics, true colour and tmux passthrough. Unsupported terminals fall back
to ANSI. Set `SYSTEMSCAPE_RENDERER=ansi` in the launch environment to skip
probing. Use `systemscape --renderers` to check the installed binary.

### The slim harness image (`Dockerfile.workspace.harnesses`)

This image carries the four coding harnesses, the two monitoring TUIs, `stratum-ws-bridge` and `stratum-sessions`. (The workhorse image, below, is built differently.) It is built from a staged context, not from the repository root. The harness binaries come from the build host (an explicit path per tool, else its `PATH`): they are not fetched by version and checksum, so the build host is part of what you trust. The bundle records what it took (below), and you can pin each binary's sha256.

1. On a Nix host that has the harnesses, stage the context:

   ```sh
   deploy/workspace-bundle.sh /tmp/ws-ctx - [-]
   ```

   `-` means `stratum-ws-bridge` is built in the image (and, as the optional third argument, `stratum-sessions`; `-` is its default), from the source the script stages under `src/` with `deploy/registry-workspace.sh`, `deploy/Cargo.lock` and `deploy/cargo-auditable.sha256`, with `cargo-auditable` and `--locked`, as `deploy/Dockerfile` builds it. A path in either place stages a prebuilt binary, which wins over the built one. Both binaries are built with `cargo auditable build --release --locked`, and the build fails unless each carries the `.dep-v0` section. `stratum-sessions` is a member of the deployment workspace (`deploy/registry-workspace.sh`) and has its entry in `deploy/Cargo.lock`.
2. Build it where the Docker daemon is (the bind paths are the host's):

   ```sh
   docker build -f deploy/Dockerfile.workspace.harnesses -t stratum-workspace:<version> /tmp/ws-ctx
   ```

   The first stage needs the network (crates.io); the final stage and its check do not.

Pinning and provenance. For each of `claude`, `codex`, `agy`, `opencode` and `systemscape`, `<TOOL>_BIN` (for example `CODEX_BIN=/opt/codex/codex`) names the file to bundle instead of the `PATH` lookup, and `<TOOL>_SHA256` is the sha256 the bundled file must have (after a Nix `.<tool>-wrapped` is unwrapped). A path that is not executable, a hash that does not match, or a pin on a tool that cannot be found stops the bundle. Every bundled binary, including a prebuilt `stratum-ws-bridge` or `stratum-sessions`, gets a line in `etc/harness-manifest.tsv` (name, source path, the first line of `--version`, sha256), which the image carries at `/etc/stratum/harness-manifest.tsv`. Read it in a running workspace to see which build is in the image. The bundle also stops, naming the binary, if a Nix store path in its ELF headers does not exist on the build host, or if a staged Nix glibc names no directory with `libgcc_s.so.1`. Without Nix on the build host, use harness builds that need no Nix store (static or system-glibc builds), so that nothing has to be resolved:

```sh
CODEX_BIN=/opt/codex/codex CODEX_SHA256=<sha256 you verified> \
OPENCODE_BIN=/opt/opencode/opencode \
  deploy/workspace-bundle.sh /tmp/ws-ctx -
cat /tmp/ws-ctx/etc/harness-manifest.tsv
```

Not fetched by version and checksum, on purpose. `openai/codex` and `anomalyco/opencode` publish GitHub releases with a per-asset sha256, but those digests come from the same place as the files, and the Linux assets were not built into this image or loaded in it; `claude` and `agy` were not checked for a public checksummed release. Until that is done on a host, pin with `<TOOL>_SHA256` against a checksum you verified yourself. `agentbox-sessions` is no longer bundled: the image's tabs are applied by `stratum-sessions`.

What the staging copies. With `nix-store` on the build host, the full runtime closure of each harness's package, less the harness packages themselves (they are already in `bin/`). Without it, the Nix libraries each binary's interpreter and `RUNPATH` name, and every store path the staged glibc's `libc.so.6` and loader name. glibc loads `libgcc_s` at run time for unwinding and thread cancellation, looks only in the "system search path" stored in its loader, and no `RUNPATH` names it; at alpha.20 a binary without it failed only when it first needed it.

What the image build checks. The last step runs `deploy/workspace/check-binaries-load.sh` with no network. A Nix glibc must have every store path its `libc.so.6` and loader name, and a `libgcc_s.so.1` in a directory the loader reports as its system search path (`ld.so --help`); one elsewhere in the store does not count. Every ELF file in `/usr/local/bin` is run with `--version` (10 seconds, no input, a throwaway home) and the build fails if it cannot be executed or its output says a library is missing. A binary that does not know `--version` passes if it loads. The script is bind-mounted, so it leaves nothing in the image.

The attach script and `sessions.toml` start `systemscape` only if `systemscape --version` succeeds within 5 seconds, so a binary that cannot load falls back to `top` or `ps` and the tab stays open.

Release step, once per release, on a host (CI does not build this image): stage a context and prove that a broken bundle fails the build. Each of these must fail at the load-check step, and the unmodified context must pass.

```sh
build() { docker build -f deploy/Dockerfile.workspace.harnesses -t ws-check /tmp/ws-ctx; }
deploy/workspace-bundle.sh /tmp/ws-ctx -
build                                                  # must pass
rm -rf /tmp/ws-ctx/nix-store/*-glibc-*;  build         # must fail: a binary cannot be executed
deploy/workspace-bundle.sh /tmp/ws-ctx -
rm -rf /tmp/ws-ctx/nix-store/*-gcc-*-lib /tmp/ws-ctx/nix-store/*gcc-*-libgcc
build                                                  # must fail: no libgcc_s.so.1
```

The second glob has no hyphen before `gcc` on purpose: `libgcc_s.so.1` can sit in `xgcc-<version>-libgcc` as well as in `gcc-<version>-lib`, and `*-gcc-*-libgcc` does not match the first, so a build that must fail would pass (seen on a host at alpha.22). Record the output with the host run. Then, in a workspace from the image: the System, Activity and Federation tabs stay open, and `agy mcp list` lists the projected servers (`~/.gemini/config/mcp_config.json`).

## Networks

Five networks in the node project, each joining only the ends that need it. The tenant project has none: the runner and every job container run with `network_mode: none`.

| Network | Joins | Carries |
|---|---|---|
| `gate-pod` (internal) | gate, pod | Requests the gate has admitted |
| `node-pod` (internal) | node, pod | Provisioning and health checks |
| `proxy-gate` (internal) | gate, proxy | Application-key pod requests on the gate's second listener (`gate-proxy-listener:7462`; the alias exists on this network only, so the listener is bound nowhere else) |
| `gate-edge` | gate | The gate's member port on the host's loopback address (`gate-member-listener:7461`; the alias exists on this network only, so the member listener is bound nowhere else, and Docker forwards the published port to the gate's address on this network, the only non-internal one it joins) |
| `node-edge` | node | The administrator port on the host's loopback address (`node-admin-listener:7460`; the alias exists on this network only, so the administrator listener is bound nowhere else, and `pod` on `node-pod` cannot reach it). With the federation overlay the published port is forwarded to the `federation` network instead, and the overlay puts the alias there |

`signer`, `restore`, `purge`, `signer-recipients` and `keymove` have `network_mode: none`, as have `runner` and the job containers on the tenant daemon. The proxy joins `proxy-gate` and nothing else. The gate and the node share no network: they talk only over the Unix sockets in the `run` volume, which the gate mounts read-only, so a compromised gate cannot reach the administrator API or remove the sockets. The pod server has no published port and no route out of the host. Address masquerading is off on the two edge networks, so the gate and the node cannot open connections to the outside either.

## Start

From Step 3b-2 every command on `deploy/compose.yml` needs the two bridge variables, even one that starts only a one-off, because Compose reads the whole file. Keep them in an env file outside the repository and pass it each time:

```sh
cat > <node env file> <<'END'
STRATUM_RUNNER_BRIDGE=<bridge-parent>/<project>/runner
STRATUM_LEASE_BRIDGE=<bridge-parent>/<project>/lease
END
docker compose -f deploy/compose.yml --env-file <node env file> up -d --build
docker compose -f deploy/compose.yml --env-file <node env file> logs node    # prints the node DID
```

Every `docker compose -f deploy/compose.yml` command in this file needs `--env-file <node env file>`; the commands leave it out for brevity (restore, purge and the upgrades included). Before the first start the host must be prepared ([Host preparation](#host-preparation-3b-2)), and for jobs to run the tenant project must be started ([Start order](#start-order-3b-2)).

Until the node is claimed and has a canonical origin, the launcher waits, which is normal: `logs pod` shows one "waiting" line. The gate answers 503 to everything.

### Claim the node

```sh
docker compose -f deploy/compose.yml cp node:/usr/local/bin/stratum ./stratum
umask 077
docker compose -f deploy/compose.yml cp node:/var/lib/stratum/state/bootstrap-token ./bootstrap-token
stratum key generate --out ./operator.nsec
stratum --key-file ./operator.nsec setup --token-file ./bootstrap-token --expect-node did:nostr:<node>
```

The setup page is at <http://127.0.0.1:7460/setup>.

### Set the canonical origin

Step 2 runs under the fixed canonical origin named in `docs/expectations/step-2.md`. It is empty by default, and the node reads it only at start:

```sh
stratum --key-file ./operator.nsec config apply --set "node.canonical_origin=https://<canonical origin>"
docker compose -f deploy/compose.yml restart node
curl -s http://127.0.0.1:7460/readyz
```

The apply writes `canonical-origin` into the control directory, and the pod server starts. After the restart, `/readyz` shows `pod` with `"reachable": true`, the pinned version and `"open_registrations": false`. Tenant commands then take `--origin https://<canonical origin> --connect 127.0.0.1:7461`.

## Approved egress for jobs (Step 4f, slice 3)

Released in `0.1.0-alpha.18`; its host cases were run once on one rootless host: SJ116 and SJ117 passed, SJ118 passed with a local throwaway resolver, and SJ115 passed in part, after the jobs' ACL entry was added ([record](../docs/evidence/step-4f/alpha18-host-run.md), and [Upgrading from alpha.17](#upgrading-from-010-alpha17)): this is the third slice of Step 4f, with the contract at [step-4f.md](../docs/expectations/step-4f.md#step-4f-slice-3-approved-egress-for-jobs) and the guide at [scheduled jobs](../docs/guides/scheduled-jobs.md#approved-egress). It adds the one service of a node with a route to the outside, the external destinations a job may reach, and nothing for the LAN.

**Two overlays, no change to the base files.** A node that does not use them has no process with a route out, as before.

```sh
export STRATUM_EGRESS_BRIDGE=<bridge-parent>/<project>/egress     # as the tenant daemon resolves it
docker compose -f deploy/compose.yml -f deploy/compose.egress.yml up -d
docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.egress.yml up -d   # on the tenant daemon
```

| Service or change | What it holds |
|---|---|
| `egress-jobs` (`deploy/compose.egress.yml`, image target `egress-jobs`) | UID 65532, read-only root, every capability dropped, no ports. On the network `egress-out`, the only one with a route out, and on no other. Mounts `egress-run` read-only (the controller's `egress.sock`) and the egress bridge (`STRATUM_EGRESS_BRIDGE`, long form, `create_host_path: false`) read-write, in which it only places `egress.sock` inside the directory the runner made for each lease. **It mounts neither the proxy's directory nor the lease bridge, the run volume, the keys, the secrets or a signer socket**, so it holds no key, no lease secret and no secret value |
| `node` (same overlay) | One more volume, `egress-run` at `/run/egress`, and `STRATUM_EGRESS_SOCKET_DIR=/run/egress`, which makes the controller bind `egress.sock` there (mode 0600, its own directory, **apart from the proxy's**). Without the variable the node offers no egress |
| `runner` (`deploy/tenant-compose.egress.yml`) | `STRATUM_EGRESS_BRIDGE`: the runner builds the source of a job's egress mount from it, **and mounts the bridge itself read-write at `/run/egress-bridge`** (`--egress-bridge-dir`), where it makes `<lease>/` and checks it through a descriptor (a directory, not a symlink, owned by the runner's user). The runner refuses to start if the bridge is, holds or lies inside `--lease-bridge`, or if its root is missing, a symlink, owned by neither the runner's user nor root, or writable by its group or by others. Without it the runner refuses every create that asks for egress |

**The egress bridge is a host step.** Make `<bridge-parent>/<project>/egress` as root, **apart from the lease bridge**, owned by the runner's user (container UID 0 on the tenant daemon, which is the tenant daemon user on the host), mode 0755 or 0750, with **no write permission for the egress service's user on the root**, and a **default ACL on the root with two named entries**: the egress service's host user, so it can bind `egress.sock` in each directory the runner makes, **and the jobs' host user, so a job can connect to that socket**. On the rootless daemons of `stratum-host.sh` these are two different host UIDs: the service runs on the node daemon, so its user is the *node-mapped* 65532, and a job runs on the tenant daemon, so its user is the *tenant-mapped* 65532 (each is the daemon user's first subordinate UID, from `/etc/subuid`, plus 65531: the same two numbers `stratum-host.sh` uses for the lease bridge). On a rootful Docker with no user-namespace remapping both are plain 65532 and one entry covers both. Write the lease bridge's form, with the same mask: `setfacl -d -m u::rwx,g::---,o::---,u:<node-mapped 65532>:rwx,u:<tenant-mapped 65532>:rwx,m::rwx <bridge>`. The runner makes each lease directory mode 0770 and the service binds the socket 0660; with the entries inherited the socket comes out `rw-` for both users after the mask (the mask is set by the service's `chmod 0660` after `bind`), and without the job's entry the job fails with `the egress socket failed: Permission denied (os error 13)`. (The root's own access: the service lists the root on its first sweep and walks into each lease directory, so with root mode 0750 or 0700 it needs `u:<node-mapped 65532>:r-x` on the root itself, and with 0755 it has that as "other", which also lets every host user list lease identifiers. The jobs' user needs **no** access on the root: a job's mount is the lease directory itself, and its source is resolved by the daemon, not by the job. Prefer 0750 with the one service entry.) The job's `rwx` on the lease directory lets it make, rename or remove nothing there, because the runner mounts that directory **read-only** (`crates/stratum-runner/src/profile.rs:132-138`); the entry gives it access to the socket, and the read-only mount is what withholds the rest. A default ACL applies only to directories made after it is set, which suits a bridge whose directories are per lease. **Limits:** every job and workspace container on the tenant daemon runs as the same mapped 65532, and on a rootful host that UID is also every other `nonroot` container's (the node's own services, any third-party image), so the ACL cannot tell them apart: what keeps one lease's socket from another job is that a container is given only its own lease directory, and the runner refuses to start when a `--workspace-*` host path equals, contains or lies inside the lease bridge, the egress bridge or the runner bridge beside the lease bridge (compared as given, lexically; the parent directory is compared as well for `--workspace-egress-socket` alone, because that is the one flag whose parent the runner mounts; it cannot see the daemon's symlinks, bind mounts or another route to the same directory, so an operator who mounts a bridge into a workspace by such a route defeats it). The runner makes `<lease>/` (before the job is created, by an idempotent call from the controller) and mounts that one directory read-only into that lease's container; the service places `<lease>/egress.sock` (mode 0660) inside it and can neither make, rename, remove nor replace the directory, so it cannot choose what a job mounts. A process that faces the outside must not be able to write where the pod proxy's lease sockets are, which is why this is another directory. **Residual:** Docker resolves the mount source itself, after the runner's checks, in the tenant daemon's namespace; the runner checks its own view of the bridge, and what is not proved is a daemon whose view differs or a host actor with write access to the bridge. `stratum-host.sh` creates the lease and runner bridges but **not** the egress bridge: it is this hand-made step. A job reaching the socket through the mount was shown with real jobs on one rootless host at alpha.18, which is how the job's entry above was found ([record](../docs/evidence/step-4f/alpha18-host-run.md)). At alpha.19 the same host showed that the egress service's own credentials, applied from the host (not by a command inside its container), could list the root but could not create a file or directory in it, while the same credentials could write in a lease directory the runner had made ([record](../docs/evidence/step-4f/alpha19-host-run.md)); the one-line default ACL above was typed as written, with the root at mode 0750, and a real job fetched a page through the result. A rootful host was not run (SJ115). An empty directory is left behind for a lease whose container was never created; it holds nothing.

**Switching it on takes three things**, all off by default: `egress.external_enabled = true` in `stratum.toml` (take effect without a restart), the service running, and the administrator's approval of the application (`stratum application add --approve-egress external`, or `stratum application egress <application> --external on`). The host's firewall is where a node narrows what the service itself may reach (SJ116).

**A launch waits for the service.** With the overlay but no running service, a job with approved egress is given no container and its lease expires; jobs without egress are not delayed.


### The LAN class, re-consent and the actuation class (Step 4f, slice 4b)

Released in `0.1.0-alpha.19`. The LAN class (SJ170, SJ171, SJ174) has **not** been run on a host; SJ172 and the network half of SJ173 ran on one rootless host ([record](../docs/evidence/step-4f/alpha19-host-run.md)); the contract is [step-4f.md](../docs/expectations/step-4f.md#step-4f-slice-4b-the-lan-class-re-consent-the-server-name-check-and-the-actuation-class). **No new overlay and no change to either compose file**: the egress service is the same service and reads what it needs from the controller's view.

- **Switches, all off by default**, in `stratum.toml`: `egress.lan_enabled`, `egress.lan_cidrs` (the only networks the LAN class may reach, written `192.168.10.0/24`; each inside private space, canonical, at most 16; write the narrowest that hold the devices, and none that covers an address the host holds: see the host-firewall limit below, which is for rootful Docker only) and `egress.actuation_enabled`. They are live (an apply, no restart) and are not offered to a guided setup. Then `stratum application egress <application> --lan on` (and `--actuation on`) per application.
- **The service excludes its own networks by itself.** At each poll it reads the on-link routes of `/proc/net/route` and `/proc/net/ipv6_route`, and every global-scope address of `/proc/net/if_inet6` with its prefix length (the subnets of the interfaces it is attached to, `egress-out` among them, whose gateway is the host) and never connects to an address in one of them as a LAN address, whatever `egress.lan_cidrs` says. Until it has read them the LAN class reaches nothing. Residual: if both `ipv6_route` and `if_inet6` are missing while IPv6 is live (a runtime that masks both), that cannot be told from no IPv6, and the IPv6 gateway is not excluded. The subnet of `egress-out` is therefore **not pinned** in the overlay. The other bridges of the host are not on that list, and **this part of the rule is met only for the service's own bridge**. The host's **own addresses on its other Docker bridges** (the gateway of each, which is the host) are addressed to the host itself, so the host delivers them locally and Docker's isolation rules between bridges, which filter forwarded traffic, do not apply to them. A range that covers the host's address on **any** of its networks, the LAN or a Docker bridge, lets a job reach every port the host listens on there, and, unless a rule stops it, the ports other containers publish. **Until a rule is measured on your host, keep `egress.lan_cidrs` off every address the host holds, on the LAN and on every bridge.** Two host firewall rules are written down below for **rootful Docker with the iptables backend only**; Stratum does not write them and has not run them. (1) For the host's own listeners and every address it holds, which are delivered locally: an INPUT rule on the `egress-out` bridge interface, for example `iptables -I INPUT -i <egress-out bridge> -j DROP`, with an exception for any host service the egress service must reach. (2) For ports that **other containers publish** on those addresses: a connection to `host-address:published-port` is rewritten to the container in `nat/PREROUTING` and then takes the **FORWARD** path, which the INPUT rule does not see, so it needs its own rule in the `DOCKER-USER` chain, for example `iptables -I DOCKER-USER -i <egress-out bridge> -m conntrack --ctstate DNAT -j DROP`. `DOCKER-USER` does not exist under Docker's nftables backend, where rule (2) has no such form. Both rules are repeated under `ip6tables`. Whether Docker's own isolation chains already drop that rewritten cross-bridge packet depends on the Docker version, the firewall backend and `userland-proxy`, and it has **not been measured** here, so nothing is claimed for it. **Neither rule is shown to act under rootless Docker, which is the documented deployment of the egress service, and no rootless form is documented or measured yet.** There the `egress-out` bridge exists only inside rootlesskit's network namespace, so `iptables -I INPUT -i <egress-out bridge>` run on the host matches nothing and is accepted silently, and the host's `DOCKER-USER` chain is not the one that daemon manages; the path out of that namespace depends on the network driver (slirp4netns or pasta). One observation, at `0.1.0-alpha.18` on one rootless host and not a guarantee ([record](../docs/evidence/step-4f/alpha18-host-run.md)): from the `egress-out` network the host's own TCP ports on its private network were reachable at network level, while the service's classifier refused those addresses. From `0.1.0-alpha.21` the service also refuses every address in `STRATUM_EGRESS_HOST_ADDRESSES`, the host's own addresses, which it cannot read from inside its own network namespace and is therefore given: in the LAN class a resolved address on the list is refused (recorded as `lan_host_address`), in the external class likewise (recorded as `host_address`), the job seeing `address_class` for both, and with ranges set and the list empty every LAN tunnel is refused as `host_addresses_unset`. That list is read at start, so it does not cover an address the host gains later, such as the gateway of a bridge made afterwards, and the firewall rules above stay the answer for those; the refusals have not been run on a host (SJ175a). Host cases SJ171 and SJ173 test both paths (a host listener and a published container port, each on the host's LAN address and on another bridge's gateway) and each run **says which Docker mode it covers**: rootful with the iptables backend, or rootless with slirp4netns or pasta. A run in one mode says nothing about the other.
- **LAN reachability under rootless Docker is unmeasured.** Whether a container on a masqueraded bridge reaches a device on the LAN from here has not been run (SJ170).
- **Schema 10, one way.** Four columns on the two egress tables of schema 9; every existing row reads as the LAN class off, actuation off and no LAN destinations, and an installation consented under slice 3 keeps exactly what it consented to. An older controller refuses a schema 10 file: take a backup first (`stratum backup`).
- **Upgrade order**: the egress service **before** switching the LAN class on. With the class off the view the controller sends is the slice 3 view, byte for byte; with it on, an older service refuses the new members and so every poll, and closes its tunnels after 300 s. Upgrade clients with the node: an older client cannot consent to the version 2 terms (exit 67).
- **An external tunnel must now open with a TLS hello naming the destination**, which **breaks behaviour released in `0.1.0-alpha.18`**: an approved application that sends plaintext through an external tunnel used to be tunnelled, and now gets the 200 and then a closed connection (recorded as `server_name` in the audit log). Applications that speak TLS to their destination are unaffected. LAN tunnels are not checked.
- **An IPv6-only service network has no LAN class.** The service needs an IPv4 on-link route to trust its reading of its own networks (and an IPv6 table that shows its global address, if it has one); without them the LAN class reaches nothing. It fails closed.
- **The node's own address on the LAN is refused (from `0.1.0-alpha.21`).** The service excludes the networks it is attached to (its bridge, whose gateway is the host) by itself, and the host's other addresses from the list in `STRATUM_EGRESS_HOST_ADDRESSES`. With the node at `192.0.2.10` and `egress.lan_cidrs = ["192.0.2.0/24"]`: `config apply` refuses that range (422, "entry N holds an address of the node's host") when the controller has been given the host's addresses, and the egress service refuses a dial to `192.0.2.10` (the job sees `address_class`; the usage row and audit trail record `lan_host_address`) while it still connects to the other addresses in the range; with the list empty it refuses every LAN tunnel as `host_addresses_unset`. **Keep the ranges off every address the host holds anyway:** the list is read at start, so an address the host gains later is not on it, and the firewall rules above are for rootful Docker with the iptables backend only, with none documented or measured under rootless Docker (SJ171, SJ175a). A range stored by an earlier release is not re-checked at start: see [Upgrading from `0.1.0-alpha.20`](#upgrading-from-010-alpha20).
- **The service now depends on `rustls` 0.23** with no features but `std` (only `rustls::server::Acceptor`, to read the server name out of a `ClientHello`; no provider, no certificate). `cargo tree -p stratum-egress` shows no `ring` and no `aws-lc` under it, so the `egress-jobs` image gains no TLS provider.

## The job start gate (issue 129)

**Nothing in this section has been run on a host.** It is tested against the fake engines only, and it is off by default. Leave it off until the real-engine runs listed below have passed.

The gate holds a job's original command until the runner has read the container's real cgroup limits and the controller has opened the signing window. It exists because, on a rootless daemon with the systemd driver, a very short job can be gone, with its scope, before the runner reads its limits. Without the gate that attempt is counted `limits_not_applied` and retried. The design is on [the runner's page](../docs/crates/stratum-runner.md#the-start-gate-issue-129).

**Installing the shim.** Build `stratum-start-gate` as a static binary (for example `cargo build --release -p stratum-start-gate --target x86_64-unknown-linux-musl`) and install it on the host where the tenant daemon can reach it: a regular file, mode 0755 (or 0555, as a file in a read-only store has it), in a directory only its owner can write. **The owner is UID 0 as the runner sees it.** On the rootless tenant daemon the runner is container UID 0, which is the tenant daemon's user on the host, and a file owned by host root shows there as the overflow UID 65534 and is refused. So install the shim owned by the tenant daemon's user (that user already controls the daemon, so nothing is lost); on a rootful daemon, UID 0 is root. The runner refuses to start with the flags on if the file is a symlink, is not owned by UID 0, is writable by its group or others, has a setuid, setgid or sticky bit, or is not a statically linked ELF executable for the runner's own architecture: a shim with a program interpreter (`PT_INTERP`) or a script would be loaded by the image's own loader or shell and run image code before the limits are verified. The runner checks the file once, at start, and does not check the directories above it, so keep them writable by the shim's owner only. The tenant daemon's user needs read and execute access to the file and to every directory above it, and the file system must allow execution (no `noexec` mount).

**The release directory.** Make one directory for the per-lease release directories, owned by the runner's user (on the rootless tenant daemon that is container UID 0, which is the tenant daemon's user on the host, so `chown` it to that user and not to another account) and writable by neither group nor others (mode 0755). The runner makes `<dir>/<lease>/` in it and writes `go` there to release a job. The runner and the tenant daemon must see this directory at the same path, and the daemon's user must be able to read it. Nothing else may write there. A refused create can leave an empty `<dir>/<lease>/` behind; the egress bridge has the same residual, and it is safe to remove an empty one.

**The compose overlay.** The runner reads the shim and the directory in its own container, and the daemon binds them from the host, so both must be at the same path in both. Layer `deploy/tenant-compose.gate.yml` over the tenant project's file with `STRATUM_START_GATE` and `STRATUM_START_GATE_DIR` set to the host paths. It mounts the shim read-only and the directory read-write at those paths and sets the two environment variables, which are the flags below:

```sh
docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.gate.yml up -d
```

Without the overlay the runner has neither path and does not start with the flags on.

**The flags.** Give the runner both, or neither:

```sh
stratum-runner serve ... \
  --start-gate /opt/stratum/stratum-start-gate \
  --start-gate-dir /srv/stratum/release-gate
```

The environment variables `STRATUM_START_GATE` and `STRATUM_START_GATE_DIR` do the same. With neither flag, every create is exactly what it was before. With the flags on, a job's profile is `job/3` (`job/4` with approved egress), so a container created by an older runner and not yet started is refused as `container_identity_conflict` rather than started without the gate. An image with neither an entrypoint nor a command is refused with `image_has_no_command`.

**The deployment order.** The controller must have the release call before the runner's flags are turned on. A controller without it never sends a release, so every gated job would sit held until its lease deadline. Install the shim and the directory, upgrade the controller and check it, then restart the runner with the flags (the overlay).

**Not run on a host:** the shim as PID 1 of a container, where it has no SIGTERM handler (the runner kills a held container instead of stopping it, so no stop waits the 10 s grace; the fake engine does not show PID 1 behaviour); an image with `/.stratum` in its own layers or as a symlink, whose bind targets resolve through the image; the rootless daemon binding the shim file and the release directory; the shim under a read-only root, all capabilities dropped and no-new-privileges, in scratch, distroless and musl images; the scope staying in place with the final limits while the job is held, and the 2 s poll being enough; a fast successful exit, failed verification with no payload side effect, and an interrupted start (the runner killed between start and release, and again after the marker was written), each on a real rootless daemon.

## Known issues in `0.1.0-alpha.18`: the egress overlay

Both were found on a real host ([record](../docs/evidence/step-4f/alpha18-host-run.md)). The first stops the node; the second stops a job's egress. The record shows that the node did not report ready and that the volume was worked round by hand; the log line quoted below is not in the captured output.

### The node does not start

**Symptom.** With `compose.egress.yml` layered over `compose.yml`, the `node` service restarts in a loop on the first `up` and logs `stratumd refused to start: controller socket could not be bound: Permission denied (os error 13)`.

**Cause.** The overlay mounts a new named volume, `egress-run`, at `/run/egress`, where the controller (UID 65532) binds `egress.sock`. The alpha.18 images had no `/run/egress`, so Docker created the volume root-owned and the controller could not write to it. Every other named volume has its mount point in the image, owned by 65532.

**Fix.** The `node` and `egress-jobs` images now carry `/run/egress`, owned by 65532, like the other mount points (at alpha.19 with mode `0755`, not the `0700` this paragraph first said, and at `0700` from alpha.20; see [the finding](../docs/evidence/step-4f/alpha19-host-run.md#findings)). That repairs a node that has not yet created the volume. **Measured on one rootless host** ([record](../docs/evidence/step-4f/alpha19-host-run.md)): a root-owned, empty `egress-run` volume that made the alpha.18 node loop was repaired by the upgrade **without removing it**: the alpha.19 node came up with no restart and Docker had changed the empty volume's owner to 65532 at its first use. A non-empty volume and a rootful host were **not** measured. If the node still loops after the upgrade, or your volume is not the measured case, use the remedy below; it is safe either way. The fix is in `0.1.0-alpha.19` (see [Upgrading from `0.1.0-alpha.18`](#upgrading-from-010-alpha18)). A node that keeps the `0.1.0-alpha.18` images runs without it, and a plain `up -d` on a host that has the old images cached does not pick it up.

**Remedy for a node that already created the volume.** Take the node project down, remove the volume, and bring it up with the fixed images. The volume holds only a socket that the controller makes again at start, so nothing is lost:

```
docker compose -p <project> -f deploy/compose.yml -f deploy/compose.egress.yml down
docker volume rm <project>_egress-run
docker compose -p <project> -f deploy/compose.yml -f deploy/compose.egress.yml up -d --build
```

Use the same `-f` and `--env-file` arguments as you start the project with. A `down` without `-v` leaves the other volumes alone; do not add `-v`.

### A job cannot reach its egress socket

**Symptom.** A job with approved egress fails with `the egress socket failed: Permission denied (os error 13)`.

**Cause.** The host step for the egress bridge gave the default ACL only to the egress service's host user. The runner makes each lease directory mode 0770 and the service binds the socket 0660, so the job, which runs as 65532 on the tenant daemon (a different host UID from the service's on rootless daemons), had no entry. The text above and the comments in `compose.egress.yml` and `tenant-compose.egress.yml` are corrected here.

**Remedy.** Add the job's entry to the bridge root's default ACL with the command in [the egress bridge step](#approved-egress-for-jobs-step-4f-slice-3). No restart and no volume change: a default ACL is inherited only by directories made after it is set, and lease directories are made per lease, so the next job's directory and socket have the entry. A lease directory made before the change keeps its old ACL; its job fails, and the next lease is fine.

## Before switching to the source-built runner

The runner in this checkout mounts `/run/egress`, `/run/memory` and `/run/sidecars` read-only. **Save work before upgrading.** The next workspace ensure, normally during attach, replaces a worker with an older writable mount. This ends its tmux sessions. Restarting the runner alone leaves those workers in place. The slot and persistent cache stay intact.

Check existing workers on the tenant daemon. Set `WORKER` to one workspace container ID and run

```sh
docker inspect --format '{{json .Mounts}}' "$WORKER" |
  jq -r '.[] | select(.Destination == "/run/egress" or .Destination == "/run/memory" or .Destination == "/run/sidecars") | [.Destination, .RW] | @tsv'
```

Any `true` here means that mount will change. After replacement, expect `false` for each configured directory. A missing directory means the worker has no such mount. Mount protection still permits connections, so remove obsolete routes separately. To test the Linux behaviour without touching workers, run `bash deploy/host/tests/workspace-socket-mounts.sh` on a Linux host with Python 3, util-linux and permission to create a private mount namespace. It uses disposable listeners and checks reconnection after each socket is replaced.

## Upgrading from `0.1.0-alpha.30`

`0.1.0-alpha.31` collects the work on `main` since 19 December 2026. **There is no store schema change**: `DB_SCHEMA_VERSION` is still 11. **Nothing new in alpha.31 has been run on a host**, except that the window views (D30) ran in disposable Docker containers ([record](../docs/evidence/d30-docker.md)).

**What you must do.**

1. Take `stratum backup` first, as at every release, and keep the image IDs and Compose inputs you run now: they are the way back.
2. Choose a quiet time. Recreating the runner and the workspaces ends the tmux sessions in them. The slots and the persistent caches stay.
3. Rebuild the images at `0.1.0-alpha.31`, all of them together (the pod server moves too, below), and recreate the runner before the node project. Update the client with `cargo install stratum-node-cli --version 0.1.0-alpha.31 --locked`.
4. Rebuild and reinstall the host services checked against `deploy/host/RELEASE_VERSION`, such as `stratum-relay`, then run `stratum-host.sh check`.
5. A workspace image needs Bash 5.1 or newer, `mkfifo` and a tmux with the `ignore-size` and `active-pane` client flags (3.3a was tested): every attached terminal now runs under the window supervisor, also when no client asks for the list of windows.
6. If the node is held after a restore, read the first point below before you upgrade.

**What is new and off until you turn it on:** spoken input and replies in a session (`--session-voice`, [D31](../docs/design/session-voice.md)); a GPU in a workspace through CDI (`--workspace-gpu`); verified callers for team memory (`--provider-attestation-key`, [guide](../docs/guides/team-memory.md)); a daily signed audit checkpoint (`--audit-checkpoint-dir`, [guide](../docs/guides/audit-checkpoints.md)); the simulated board responder ([D33](../docs/design/ADR.md)); and the skill modules and commands under `skills/` and `commands/` ([D36](../docs/design/addons.md)). Gateway tool classes report and refuse nothing until you say so ([tool classes](../docs/crates/stratum-gateway.md#tool-classes)).

**Library changes.** `stratum-node-core`, `stratum-node-config` and `stratum-animation` have no source change and are republished because the four crates pin each other's exact version. `stratum-node-cli` prints, with a new invitation, the host command that checks the hub's credentials before a second member joins (D22); its help says that a held node waits for `verify-restore`. `stratum-hub` stays at `0.1.0-alpha.23`.

**What changes for everybody:**

- **A node held after a restore needs a recorded `verify-restore`.** `stratum federation release-hold` is refused with 409 until `stratumd verify-restore`, run with this build, has passed for the restore that holds the node. A pass by an older build was not recorded, so a node that is still held when you upgrade must run it again, with the backup it was restored from ([Restore](#restore)). A node that is not held is not affected.
- **A configuration apply no longer ends any hold**, including one from a restore recorded before `0.1.0-alpha.25`.
- **A federated message that names a recipient is taken only while that recipient is an active member.** One for a key that is not a member, or is suspended, not yet active or removed, is refused before anything is stored and counted in `federation.message_rejected` as `recipient_not_member`. The sending node is not told: its outbox reads `published`, which has only ever meant that the relay took the message.

**The pinned pod server moves to `solid-pod-rs-server` 0.5.0-alpha.30.** The controller pins the exact version, so `/readyz` reports the pod as degraded until the `pod` image is the new one: bring the images up together. No setting changes, and nothing in a pod is rewritten. This has not been run on a host.

- **A full replay guard is now 429, not 401.** The pod server counts live signed requests per signing key (1,024) and for the whole server (65,536 by default; 10,000 before), and answers 429 with `Retry-After` when either is full. The gate's own limits keep a node far below the second. A member can reach the first only by signing reads dated ahead, and then only that member is refused.
- **After the pod server restarts,** a request signed more than a second before the start is refused 429 for one minute. The `stratum` client waits and signs again. In a browser the member may have to try again by hand. A device whose clock runs two seconds or more behind is affected for about as long as it lags.
- **Leave the proxy settings alone.** The launcher starts the pod server without `JSS_TRUST_PROXY`, `JSS_NIP98_LOCAL_CLIENTS` or `JSS_NIP98_PROXY_PEERS`, and none can be passed through it. That is right while the `gate-pod` network has a private address range (RFC 1918 or an IPv6 unique-local one), as Docker's defaults do. If the daemon's `default-address-pools` are set to anything else, `100.64.0.0/10` included, the pod server counts the gate as one ordinary client: all members then share 2,048 live requests, about 34 a second. Give `gate-pod` a private range before you upgrade such a host.
- **The pod server logs one warning at every start, and it is expected:** "a reverse proxy appears to be in front of this server", advising `--trust-proxy` or `--nip98-proxy-peers` (`JSS_NIP98_PROXY_PEERS`) to name the proxy. The proxy it means is the gate. The launcher does not name it. The gate's address on `gate-pod` is not fixed, and although the setting also accepts a subnet (a `/16` or narrower for IPv4), the compose file fixes none; naming a proxy would not quieten the start either, as the server then logs a warning that lists it. With a private `gate-pod` range the pod server already exempts the gate's address, which is what naming it would do.
- **Purge also removes the pod server's owner record.** This pod server writes `.server/pod-owners/<key>/admin` beside `pods/` when it provisions a pod, a file named by the member's public key. `stratumd purge` now deletes it after the pod and prints `deleted .server/pod-owners/<key>`. It also deletes a temporary file named by the key (`pods/.<key>.acl.solid-pod-tmp-…`), which an earlier purge left behind if the pod server had been killed while writing. To look for one from a member you have already purged, list `pods/.*.solid-pod-tmp-*` and `.server/pod-owners/` in the pod volume. To remove it, run `stratumd purge` for that member again: a finished purge can be repeated, and it deletes what an earlier one left, including the owner record, if you purged with a build of `main` that already had this pod server but not yet this change.
- **Purge checks its own work.** It lists the volume again at the end. If anything named by the member's key is there, which means the pod server was still running and writing, it exits non-zero, names what it found and does not record the purge as done. Stop the pod server and run it again.
- **A signed `COPY` must name its source in the URL** (`?source=`). Through the gate nothing changes: it takes only GET, HEAD, PUT and DELETE for a pod, and has always refused `COPY`. It matters only to a program that signs its own requests to the pod server directly.
- **Pages stored in a pod** are now sandboxed by the pod server too. The gate already sets its own `sandbox` policy on every pod answer, so members see no change.

## Upgrading from `0.1.0-alpha.29`

`0.1.0-alpha.30` adds opt-in `node.session_browser_origins` and browser WebSocket attach tickets via `Sec-WebSocket-Protocol` (D28) without changing `DB_SCHEMA_VERSION` (stays at 11) and without altering `node.browser_origins` / FT78 when `node.session_browser_origins` is left empty. **Nothing new in alpha.30 has been run on a host yet.**

**What you must do.**

1. Take `stratum backup` first, as at every release.
2. Rebuild the images at `0.1.0-alpha.30` and recreate the runner before the node project, then update the client with `cargo install stratum-node-cli --version 0.1.0-alpha.30 --locked`.
3. Rebuild and reinstall host binaries checked against `deploy/host/RELEASE_VERSION` (such as `stratum-relay`).
4. To enable a federated forum PWA origin (such as `https://dreamlab-ai.com`) to attach to interactive member sessions, apply `node.session_browser_origins = ["https://dreamlab-ai.com"]` via `stratum config apply` (apply class `Live`, no restart required).

## Upgrading from `0.1.0-alpha.28`

`0.1.0-alpha.29` follows the alpha.28 host runs ([record](../docs/evidence/step-5/alpha28-host-run.md)). **There is no store schema change**: `DB_SCHEMA_VERSION` is still 11 and the release adds no migration, so the controller starts on an alpha.28 store without a `store.migrated` record, and the backup you take is a precaution, not the only way back. One change can still make a rollback unsafe: a stored one-occurrence calendar schedule (below) is text that an alpha.28 controller cannot parse. **Nothing in alpha.29 has been run on a host.** The tests cover it against fakes and stand-ins only.

**What you must do.**

1. Take `stratum backup` first, as at every release. Keep it until you have no one-occurrence schedule installed (see "One-occurrence calendar schedules").
2. Rebuild the images at the new tag (every image is tagged with the version, so the Compose files name `0.1.0-alpha.29`) and recreate the runner before the node project, as before. `cargo install stratum-node-cli --version 0.1.0-alpha.29 --locked` for the client.
3. Rebuild and reinstall the host services whose version `stratum-host.sh check` compares with `deploy/host/RELEASE_VERSION`, in particular `stratum-relay`, so that a relay left at alpha.28 does not report a failed item.
4. Nothing in your settings, manifests, consents or Compose overrides needs changing. **The start gate is off by default: do nothing for it unless you mean to turn it on.**
5. If you run a workhorse workspace image, read "Workspace and workhorse changes" below before you rebuild it: several shared routes and a credential are gone from the default profile.

**Library changes.** The three crates are republished at alpha.29. `stratum-node-core` gains `CalendarSchedule::single_occurrence`, the rule `CalendarRule::Once`, the manifest profile `ManifestProfile::Sidecar`, the manifest field `tools` and the function `valid_tool_name`; an installation's record gains the optional `sidecar_enabled`. `ManifestProfile` and `CalendarRule` each gain a variant, so code outside this repository that matches either exhaustively must add an arm. `stratum-node-config` has no source change and is republished because it depends on `stratum-node-core` at the exact workspace version. `stratum-node-cli` gains `stratum app` sidecar commands (capabilities, invoke, stop, start, mcp, catalogue) and further TUI views (Applications among them). `stratum-hub` stays at `0.1.0-alpha.23`. The controller, the runner, the start-gate shim and `stratum-deploy` are never published.

### One-occurrence calendar schedules

A calendar schedule may be `once YYYY-MM-DDTHH:MMZ`, one whole UTC minute, with the UTC zone only. It has no following occurrence, uses the ordinary calendar cursor and the missed-run policy (`--missed skip` drops it when it is more than 300 seconds late; `run-latest` makes it up however late), and an elapsed time is refused on install or schedule change. Existing recurring schedules are unchanged. **Mixed versions:** an alpha.28 or older controller, or a restore onto one, cannot parse a stored `once` calendar, so keep the backup and a compatible build until the occurrence has passed and the installation is withdrawn. The guide is [scheduled jobs](../docs/guides/scheduled-jobs.md). The schedule view and the hold notes of alpha.28 are as they were; a hold note that has expired is now also cleared while an earlier job of the installation still blocks the cursor.

### Supervised pod application sidecars and member-scoped tools

A manifest may now have the profile `sidecar` with one to sixteen `tools` names, and no `schedule` and no workspace mode. The controller supervises such an installation with its existing pod grant, runner lease and proxy socket, and exposes signed capability discovery and bounded dispatch; the client gains `stratum app capabilities`, `invoke`, `stop`, `start` and `mcp`, and the TUI an Applications view. **A manifest with the profile `job` is refused if it carries `tools`, and an older node refuses a `sidecar` manifest**, so add no sidecar application until the node and the client are at alpha.29. Nothing changes for an installed job. The walk-through is [pod applications](../docs/guides/pod-applications.md). The alpha.29 libraries on crates.io carry the sidecar profile, so the default image build needs no extra argument; the published alpha.28 libraries predate it. **Not run on a host.**

### The job start gate (issue 129), off by default

The runner gains two flags, `--start-gate` and `--start-gate-dir` (environment `STRATUM_START_GATE` and `STRATUM_START_GATE_DIR`), given together or not at all, and the overlay `deploy/tenant-compose.gate.yml`. With neither flag every create is as it was. **There is nothing to do on upgrade unless you enable it, and it has not been run on a host**: it is tested against the fake engines only, and issue 129 stays open. To enable it, follow [The job start gate](#the-job-start-gate-issue-129): install the static shim, make the release directory, upgrade and check the controller (the controller must have the release call before the flags go on), then restart the runner with the overlay. A refused release now ends the lease before the held container is stopped; the section lists the cases not yet run.

### Workspace and workhorse changes

- **Harness bundle pins (issue #47).** `deploy/workspace-bundle.sh` takes `<TOOL>_BIN` and `<TOOL>_SHA256` for each of `claude`, `codex`, `agy`, `opencode` and `systemscape`, writes `etc/harness-manifest.tsv` (source, version and sha256 of every bundled binary; in the image at `/etc/stratum/harness-manifest.tsv`), and stops when a Nix store path a binary names is missing on the build host or a staged Nix glibc has no `libgcc_s.so.1`. It used to warn on the second. **Behaviour change:** a build host that relied on the warning now has to fix the bundle. Only a rebuilt harness image carries the manifest; see [the slim harness image](#the-slim-harness-image-dockerfileworkspaceharnesses). Not built on a host yet.
- **Workhorse toolchain images and project catalogues.** The workhorse bundle can take a pinned `TOOLCHAIN_IMAGE` (a digest reference) in place of a Nix store, and the skill catalogue is the project's own (`stratum-skills build --strict`); see "Workhorse toolchain images" in [the workhorse profile](#workhorse-profile-single-operator-workstation). The image gains `psql` and ShellCheck.
- **Shared routes and credentials.** The default workhorse profile no longer includes the legacy shared mail, browser, ComfyUI, DeepSeek and Perplexity routes, and governed memory is off the shared hub unless a single-owner profile fragment is added. **On an existing installation, check the hub (`stratum-hub --check --config /etc/stratum/hub.toml`, `--list-servers`), the raw relay configuration and any remaining routes before you admit another member; rotate the old mail bearer token; and remember that removing a feature from the profile leaves the underlying listener reachable.** Rebuilding the image does not remove credentials from persistent homes. The steps are in the workhorse section.
- **Read-only service sockets.** Workspace service sockets are mounted read-only; the workspace shows member-private sockets under `/run/member-apps`. The tests in `deploy/host/tests/workspace-socket-mounts.sh` need user namespaces, which some sandboxes refuse.

### Other changes

- **Startup warnings and member recovery.** The controller warns at start about a stored LAN range that overlaps a host address and a low open-file limit, and keeps serving the other members when one member row does not decode.
- **Egress proxy blocking pool.** The proxy's blocking pool is pinned to fit the unit's `TasksMax` (1536, as installed at alpha.28); if you did not install the alpha.28 unit, do so and run `systemctl daemon-reload`.
- **CI and docs.** Workflow linting, wider shellcheck coverage, a documentation reorganisation (guides moved under `docs/guides/`; old links in your own notes may need updating) and a diagram corpus under `docs/diagrams/`. Nothing to do.

### What has not been run on a host (alpha.29)

Nothing new in alpha.29 has been run on a host. Untested on a host: any one-occurrence schedule, a sidecar installation and its tools, the start gate in any form, the harness bundle with pins and its manifest, a workhorse image from a toolchain image, and a workspace with read-only service sockets. The gaps of alpha.28 and earlier ([alpha.28](#what-has-not-been-run-on-a-host-alpha28)) stand.

## Upgrading from `0.1.0-alpha.27`

`0.1.0-alpha.28` follows the alpha.27 host run ([record](../docs/evidence/step-5/alpha27-host-run.md)). **It moves the store from schema 10 to schema 11, one way**, so take a backup before you upgrade. Four parts of the node change in source: the controller (`stratumd`), the runner, the egress crate (the egress-jobs daemon and the egress proxy) and the model gateway; the federation library the node and relay use also changes. The relay has to be rebuilt from the tag for its version check, as at every release. The client gains `stratum connect`, `stratum audit tail` and `stratum tui`, and `stratum-deploy` gains `check-node`. The gate, signer, pod proxy and memory crates have no source change since alpha.27, and neither has `stratum-node-core`. See the [two-node upgrade and SSH run](../docs/evidence/step-5/alpha28-host-run.md) and the [remaining checks](#what-has-not-been-run-on-a-host-alpha28).

**What you must do.**

1. **Take `stratum backup` first**, then read "Schema 11, one way" below. A schema 11 store is refused by alpha.27 and older, so the backup is the only way back.
2. Rebuild the images at the new tag (every image is tagged with the version, so the Compose files name `0.1.0-alpha.28`) and recreate the runner before the node project, as before. `cargo install stratum-node-cli --version 0.1.0-alpha.28 --locked` for the client.
3. Install `stratum` and `stratum-deploy` from the same release on any machine that uses `stratum connect` or `stratum tui --exchange`; see "`stratum connect` and the host's `check-node` command" below.
4. **On the host, rebuild and reinstall the services that changed**: `stratum-relay` (its version is compared with `deploy/host/RELEASE_VERSION` by `stratum-host.sh check`, so a relay left at alpha.27 reports a failed item), the egress proxy and the model gateway, whose source changed. The egress proxy's unit file `stratum-egress-proxy@.service` also changed (`TasksMax` 512 to 1536, see below): install the new unit, run `systemctl daemon-reload` and restart the proxy.
5. Nothing in your settings, manifests, consents or Compose overrides needs changing. The Compose files change only in their image tags and the harness image's build.

**Library changes.** `stratum-node-core` has no source change since alpha.27 and is republished at alpha.28 because `stratum-node-config` and `stratum-node-cli` depend on it at the exact workspace version. `stratum-node-config` gains the public module `exchange` (the exchange-file types shared by the host's claim and `stratum connect`), and `serde_json` moves from a development dependency to a normal one. `SettledFile` there gains two optional public fields, `node_account` and `written_at`, and is not `#[non_exhaustive]`, so code outside this repository that builds it with a struct literal must name them; an older client refuses a newer `settled.json`. `stratum-node-cli` gains the default-on `tui` feature (it pulls in `ratatui`, `crossterm`, `signal-hook` and `semver`): depend on it with `default-features = false` to leave them out. `stratum-hub` depends on no sibling crate and stays on crates.io at `0.1.0-alpha.23`. The controller, the runner and `stratum-deploy` are never published.

**Still open.** Issues [#74](https://github.com/DreamLab-AI/stratum/issues/74), [#76](https://github.com/DreamLab-AI/stratum/issues/76), [#57](https://github.com/DreamLab-AI/stratum/issues/57), [#99](https://github.com/DreamLab-AI/stratum/issues/99), [#103](https://github.com/DreamLab-AI/stratum/issues/103), [#130](https://github.com/DreamLab-AI/stratum/issues/130), [#71](https://github.com/DreamLab-AI/stratum/issues/71) and [#47](https://github.com/DreamLab-AI/stratum/issues/47) are open at alpha.28, each partly addressed by a change below. #117 and #118, open at alpha.27, are closed (#149).

### Schema 11, one way (issue #46, PR #153)

The store moves from schema 10 to **schema 11**, one way. The controller migrates `stratum.db` at its first start, in one transaction, with one `store.migrated` record (from 10 to 11). An `0.1.0-alpha.27` or older controller refuses a schema 11 file: it reports an unsupported schema and changes nothing, so **take a backup first** (`stratum backup`). **Rollback** means restoring that backup with the older images; never start the old image on the migrated store. A backup taken at schema 10 and restored by the new controller is migrated on open, the same way.

Schema 11 adds a nullable column, `installation.schedule_floor`, the time before which a clock stepped back never re-opens an occurrence that was passed over by a pause, a schedule change, a suspension or before consent. (An occurrence that ran is protected, as before, by the job made for it, never by the floor.) The migration sets it to the installation's `activated_at` for each installation that has a calendar schedule and has been activated, so **pauses, schedule changes and suspensions made before the upgrade are not protected**: only transitions after it raise the floor. The migration touches no cursor: such an installation keeps its `schedule_cursor` byte for byte and fires at the same next occurrence. Every other table, row and audit record is as it was. Schema 11 also adds a second nullable column, `installation.schedule_hold_noted`, which remembers the end of the hold that was recorded.

**What to look for afterwards.** Exactly one `store.migrated` audit record, from 10 to 11. No `schedule.cursor_held` and no `schedule.cursor_reset` record: a clean upgrade writes neither. If one appears, check the host's clock first; a schedule changed while the clock was stepped forward is held, after the clock is corrected, until real time is within 300 seconds of the change, and a `schedule.cursor_held` record (new in this release) and a log warning say so, once per hold episode. The schedule view does not show a hold in this release. Any schedule change by the owner ends a hold on the next tick. Re-run the host check that two armed scheduled installations are unchanged field by field across the upgrade; it has not been run for 10 to 11.

### Workspace worker limits are read back at the next ensure (part of #74, PR #158)

When a workspace worker already exists, the runner now reads its four cgroup limit files back at the next ensure, as it already did when it made one. A worker whose limits read back different from its spec is **recreated, which ends that member's sessions** (tmux and anything running in the worker). A read that fails, for example on a changed cgroup layout, keeps the worker and logs `workspace worker limits not readable; an existing worker is kept`. A recreation logs `workspace worker differs from the configuration; recreating it` with `limits_mismatch=true`, and the read itself logs `workspace worker limits not applied` with the mismatching fields. So the first ensure after the upgrade recreates, once, any older worker whose limits genuinely differ from the spec, for example one made by a daemon that dropped the limits without a word. A worker that is not running is also read before it is replaced, so it may log the unreadable-limits warning. Look for these lines in the runner's log after the upgrade; none of this has been seen on a host.

### The runner says why it ended a session (part of #74, PR #159)

When a relay ends on the runner's side, the runner now sends one `EOF` frame whose payload is the reason, and the controller closes the client's WebSocket with status 1011 and that reason: one of `pty_write_timeout`, `pty_write_failed` or `protocol_error`. Any other payload becomes `runner_ended`, and an empty `EOF` keeps the empty close. No client shipped in this release displays the reason (nothing in `stratum` was changed to show it); it is visible to a client that reads close frames, and in the controller's behaviour in tests. Mixed versions, by reading and not by a run: an old controller reads the payload and closes with no reason, and an old runner never sends one, so either order of upgrade works and the reason shows only when both are new. A relay that ends because the controller stopped reading sends nothing.

### `stratum connect` and the host's `check-node` command (PRs #144, #156)

`stratum connect` is the operator's half of the split claim (`stratum-deploy --claim` is the host's half, PR #143). It runs `stratum-deploy check-node` on the host over `ssh` (or with `sh` on the host for `--local`) before each group of signed requests, as the operator's own login, so `stratum-deploy` must be executable by that login and on its non-interactive `PATH`, or in `/usr/local/bin`, `/usr/local/sbin`, `/usr/bin` or `/usr/sbin` (mode 0755). **Upgrade `stratum` and `stratum-deploy` together**: an older client refuses a newer host's `settled.json`, and a newer client refuses an older host (one with no `node_account` in the file, or no `check-node`). `check-node` exits 0 when the checks pass, 10 when they ran and refused and 11 when they could not be made; **it exits 12 when it refuses its own arguments** (a usage error, a secret-shaped argument, a DID that does not parse), which the client reports as a mismatch of the two programs. Only status 0 with the expected reply allows signing. Status 255 from `ssh` reports a local connection error. See [`docs/crates/stratum-deploy.md`](../docs/crates/stratum-deploy.md). **None of it has been run over a real `ssh` or on a host.**

### `stratum tui` (PRs #148, #162 and #163)

After the identity and any requested host checks pass, a short splash shows STRATUM and the lower-case dreamlab wordmark in purple (`#7C3AED`). Press a key to skip it or use `--no-splash` or `STRATUM_NO_SPLASH=1`. A non-empty `NO_COLOR` or a terminal smaller than 64 by 18 also skips it.

`stratum tui` is new: a read-only terminal screen with eight views (status, members, invitations, backups, federation, workspace, audit, upgrade). It signs reads only, writes no file by default, and refuses `--json`, `TERM=dumb` and a terminal that is not a TTY, naming the plain commands instead. With `--ssh` and **`--exchange <DIR>`** it makes the same host-side check as `stratum connect` (`stratum-deploy check-node`) before the screen opens and on each reconnect, and a refusal shows `REFUSED` and sends nothing signed. With `--ssh` and **without `--exchange`** (a node not deployed by the host flow) no host check is made: the node's DID is pinned and re-read before every signed request, the screen says `host check: not made (no --exchange)`, and a check that was asked for and failed is never turned into this mode. `--exchange` without `--ssh` is refused. The [host trial](../docs/evidence/step-5/alpha28-host-run.md) used SSH without `--exchange` in a pseudo-terminal. The extra host check still awaits a live trial. A client built with `--no-default-features` has no `tui` command.

### Other changes

- **`stratum audit tail` (PR #146).** A new administrator-signed, read-only route, `GET /api/v1/audit/records?after=<seq>&limit=<n>`, and the client command. The signature now covers the query string. Nothing to do.
- **Egress, gateway and attach (PR #147).** A job refused for a host or LAN address is told a generic `address_class`; the specific reason stays in the operator's usage and audit record (issue #58). The gateway tightens an existing state directory to mode 0700 and warns once if it cannot (#72). `stratum attach` against a session ceiling far ahead of the clock shows the server's message at once instead of retrying for 180 seconds (#105). If a job's code matched on the old refusal reason, it now sees `address_class`.
- **Federation and signer (PRs #149, #154).** The federation start wait probes the signer actively (#104); a refused first backup on a restored node names the signer and the `signer-recipients ... set <recipient>` command (#117); duplicate federation wraps are counted and reported in the log at most every ten minutes (#118). Nothing to do.
- **Egress proxy unit (PR #152).** `TasksMax` in `stratum-egress-proxy@.service` goes from 512 to 1536, because the 1024 connections are async tasks and the threads come from the runtime and the blocking pool. Install the new unit as in step 4 above. A removed member whose purge is done is still enforced after a restart, as before (#76 stays open).
- **Config preview (PR #151).** `POST /api/v1/config/preview` now reports `egress.lan_cidrs` that overlap a host address, as `apply` and `claim` already did, so a preview that was clean before may now report an error. The configuration is not re-checked at boot (#57 stays open).
- **CI and checks (PR #150, #161).** Federation and web checks, `shellcheck` on `scripts/` and a review-by date check in `deny.toml`. Nothing to do.
- **Harness image (PR #155).** `deploy/Dockerfile.workspace.harnesses` builds `stratum-sessions` from source. No node image gains it. Not built here as an image.
- **Notes left open after earlier reviews (PR #161)** are comments, documents and tests only.

### What has not been run on a host (alpha.28)

The [alpha.28 runs](../docs/evidence/step-5/alpha28-host-run.md) covered three store migrations, one running worker, two stopped workers, two active calendar schedules, audit reads and the operator TUI over SSH without `--exchange`. The [workspace image trial](../docs/evidence/step-5/harness-and-fast-exit.md) used a separate source revision and the alpha.27 deployment lock. The tagged alpha.28 harness image has yet to be built in a host trial. Neither run reinstalled the relay, ran `stratum-host.sh check` or tested a federated exchange.

Still untested on a host are a migrated active calendar reaching its next occurrence, the clock hold and reset paths, an ensure that recreates a mismatched worker or keeps one with unreadable limits, a client displaying the runner’s end reason, `stratum connect`, `stratum-deploy check-node`, the TUI with `--exchange` and the new egress proxy unit. The base layout without federation, pods-only profile, `stratum-host.sh node-daemon`, rollback and an arm64 deployment also remain open. See the [earlier gaps](#what-has-been-run-on-a-host-alpha27-and-what-has-not).

## Upgrading from `0.1.0-alpha.26`

`0.1.0-alpha.27` follows the alpha.26 host run ([record](../docs/evidence/step-5/alpha26-host-run.md)); the alpha.27 host run is [recorded here](../docs/evidence/step-5/alpha27-host-run.md). It closes issue 123, the administrator listener that was bound on every network the node joins. **One node binary changes: the controller (`stratumd`)**, whose `--listen` now takes `HOST:PORT` as well as an address, and the Compose files, which now start the node with `--listen node-admin-listener:7460`. The gate, signer, pod proxy, runner, egress, memory and federation crates have no source change since alpha.26, and neither have `stratum-node-core`, `stratum-node-config`, `stratum-store`, `stratum-node-cli` (apart from the version) or `stratum-hub`. The rest is host tooling (`stratum-host.sh node-daemon`, `stratum-instance` checks), the unpublished `stratum-deploy` crate, and documentation (a README tour and `docs/status.md`).

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in `stratum-store`, as it was in alpha.26). No route, body type, audit action or setting is added or changed, and nothing in `stratum-node-core` or `stratum-node-config` differs from alpha.26 apart from the version. Rolling back to alpha.26 needs no restore (take `stratum backup` as you would before any upgrade); see the rollback paragraph of the administrator listener note below for the Compose files.

**What you must do.**

1. **Check the Compose version first**, as the node account: `docker compose version`. `compose.federation.yml` now uses the `!override` tag for the node's networks (`compose.pods-only.yml` already used it for other keys), which needs **Docker Compose 2.24.4 or later**. On an older Compose the result is undefined, so do not upgrade there when you use the federation overlay.
2. **Find every local override that sets the node `command`** and copy-and-edit it as described under "To upgrade" below. This is the one step that can leave a node with the old, wide listener, and it is why the section below keeps its own order.
3. Rebuild the images at the new tag (every image is tagged with the version, so the Compose files name `0.1.0-alpha.27`). `cargo install stratum-node-cli --version 0.1.0-alpha.27 --locked` for the client, which is unchanged apart from the version.
4. **On a node that federates, rebuild and reinstall `stratum-relay` from the tag and restart `stratum-relay.service`**, although its source has not changed. `stratum-host.sh check` compares the relay binary's version with `deploy/host/RELEASE_VERSION` and fails on any difference, so a relay left at alpha.26 reports a failed item.
5. Nothing in your settings, manifests or consents needs changing. In the instance file, `STRATUM_ALLOW_ADMIN_LISTEN` is new and is to be left unset (see below).

**Library changes.** None to any public item. `stratum-node-core`, `stratum-node-config` and `stratum-node-cli` have no source change since alpha.26 and are republished at alpha.27 anyway, because `stratum-node-cli` depends on both at the exact workspace version. `stratum-hub` depends on no sibling crate and stays on crates.io at `0.1.0-alpha.23`. The controller (`stratum-controller`) and `stratum-deploy` are never published.

**Still open.** [Issue #117](https://github.com/DreamLab-AI/stratum/issues/117) (a restored node's signer has no backup recipients) and [issue #118](https://github.com/DreamLab-AI/stratum/issues/118) (a resumed schedule does not make up missed runs, a refused replay leaves no trace, and `start` removes a stale staging directory) are still open at alpha.27.

### The administrator listener binds one network (issue 123)

**What changes.** The node's administrator listener used to bind `0.0.0.0:7460`, which is every network the node joins, `node-pod` included. The pod server shares that network, and the controller's loopback rule reads the `Host` header and cannot tell peers apart, so a process in the pod server could send `Host: 127.0.0.1:7460` and be answered. The release files now start the node with `--listen node-admin-listener:7460`, an alias that exists on one network only: `node-edge` (the network that carries the published port), or `federation` when `compose.federation.yml` is in use. `stratumd` resolves the name once at start and binds the one address it names.

**Before you upgrade.**

1. Check the Compose version as the node account: `docker compose version`. `compose.federation.yml` and `compose.pods-only.yml` use the `!override` tag, which needs Docker Compose 2.24.4 or later. On an older Compose the result is undefined (the alias may end up on both networks), so do not upgrade there.
2. Find every local override that sets the node `command`: `grep -l -- '--listen' <each file named in STRATUM_NODE_OVERRIDES>` (the memory-grant override in `docs/guides/memory-grants.md` is one; the release's own `compose.federation.yml` will also be listed and is not yours to edit). An override that sets `command` replaces the release's whole list, so it keeps `--listen 0.0.0.0:7460` and would leave the listener on every network. `stratum-instance` refuses to start the node on such a configuration (see below), but only after you have switched to the new release.

**To upgrade.** Never edit the override in place: the old release must keep working with the old files until you switch.

1. Unpack the new release beside the old one (for example `/opt/stratum-releases/<new tag>`).
2. For each override that sets the node `command`, make a copy and edit the copy. A relative name in `STRATUM_NODE_OVERRIDES` is read from `<STRATUM_RELEASE_DIR>/deploy/`, so copy the file into the new release's `deploy/` directory and keep the name. An absolute name is read from where it is, so copy it to a new absolute path and use that path. In the copy, change `--listen` to `node-admin-listener:7460`, and leave the node's `networks` alone (an override that sets them must keep the alias on the one network that carries the published port: `federation` with the federation overlay, `node-edge` without it).
3. In the instance file, make **one edit** that changes `STRATUM_RELEASE_DIR` to the new release directory and, if a path changed, the `STRATUM_NODE_OVERRIDES` entries to the copies. `stratum-instance` builds every Compose file name from `STRATUM_RELEASE_DIR`; changing directory does nothing.
4. Run `stratum-instance <instance> node up -d`. (A plain `docker compose ... up -d` skips every check below.) Before it starts anything, `stratum-instance` reads the resolved configuration, and for a release that carries the alias it refuses when the node service would start with a `--listen` on the unspecified address (`0.0.0.0`, `[::]`) or with none and no command, with the alias on no network, or with the alias on a network another service (the pod server) shares. It prints `REFUSED` and starts nothing. A wrong port, an alias on several networks, an alias left on `node-edge` under the federation overlay, or a command with no `--listen` are printed as `WARNING` and the node still starts, because each fails closed (the administrator port does not answer) rather than exposing it. `STRATUM_ALLOW_ADMIN_LISTEN=1` in the instance file turns a refusal into a warning, as a recorded decision.
5. The node restarts, as on any image change. Nothing else changes: no network is recreated, and the published port, the volumes and the operators' tunnels stay as they are.
6. Check that the administrator port answers on the host's loopback address, `curl -s http://127.0.0.1:<admin port>/healthz`, and read the node's resolved `--listen` alone: `stratum-instance <instance> node config node | grep -A1 -e '- --listen$'` must print `- --listen` and `- node-admin-listener:7460` and nothing else (it reads the node service only, so the gate's and the pod's own listen flags are not in it). The first check passes even when the listener is still on every network; the second is the one that proves it is not.
7. If `/healthz` does not answer, `docker logs <project>-node-1` names the reason: a name with no address, or with more than one address (for example where the node network has IPv6 enabled and the name answers with an IPv4 and an IPv6 address; the node refuses to start rather than choose, so keep IPv6 off on the node's networks).

`stratum-deploy` gives the same warnings in its images stage (it builds and starts nothing, so it never refuses on them), and refuses to build when the instance names `compose.federation.yml` and the node account's Compose is older than 2.24.4.

**Rollback.** Restore the old `STRATUM_RELEASE_DIR` and `STRATUM_NODE_OVERRIDES` lines in the instance file (one edit, back to what they were), then run `up -d`. The old release and the old override were never touched, so nothing else needs reverting. `stratum-instance` does not check a release that has no alias of its own, so the old release starts without a warning.

**Not changed.** A host-local user can still reach the published loopback port; that is the documented model. The `Host` check and the signed-request rules are unchanged.

### The controller's `--listen` takes `HOST:PORT` (PR #136)

`stratumd serve --listen` accepts `IP:PORT`, `[IPv6]:PORT` or `HOST:PORT`. An address behaves exactly as before, so a node started by hand with `--listen 0.0.0.0:7460` or `127.0.0.1:7460` is unchanged. A host name (the alias above is one) is resolved **once**, in `main`, before the runtime and the state lock start, so a refused name binds and locks nothing. It is refused when it resolves to no address, to more than one (the count is named in the message), or to a non-loopback address without `--bind-private-network`. An unspecified bind (`0.0.0.0`, `[::]`) now logs a warning line of its own, saying that every network of the namespace is bound; the `--bind-private-network` help no longer implies that the flag makes a shared namespace safe, and it does not.

### `stratum-instance` and the override check (PR #137)

`stratum-instance` reads the resolved configuration before it starts the node and prints `REFUSED` or `WARNING` as described in step 4 of "To upgrade". `STRATUM_ALLOW_ADMIN_LISTEN=1` in the instance file (see `deploy/examples/instance.env.example`) turns a refusal into a warning, as a recorded decision; leave it unset. The memory-grant override in [`docs/guides/memory-grants.md`](../docs/guides/memory-grants.md) now says that its copied node command must keep `--listen node-admin-listener:7460`, and why.

### Host script: `node-daemon`, and stage S3 of `stratum-deploy` (PR #138)

**None of this is needed by a running node, and none of it has been run on a host.** `deploy/host/stratum-host.sh` gains the command word `node-daemon` with three sub-commands: `check` (read-only), `prepare` (makes the node account's rootless Docker daemon, and only where the account has none: a daemon that is already there is never changed) and `load-image` (loads one image archive, checked by digest on a private copy, into that daemon). `stratum-instance <instance> host node-daemon ...` passes it the node user, state directory and socket from the instance file. The existing `check`, `prepare` and `undo` commands do not reach its code. `stratum-deploy` now runs stage S3 with it and can load archives for the pods-only profile; it still stops after the image stage, still cannot deploy a small host with any other profile, and is not published. Details, the files it records and the limits are in [`host/README.md`](host/README.md#the-node-accounts-daemon-node-daemon). A node that was made by hand needs nothing.

### The README is a tour (PR #139)

The repository README is now a short tour with one image per capability. The full host ledger moved, word for word, to [`docs/status.md`](../docs/status.md), and the old "What you get" list to [`docs/capabilities.md`](../docs/capabilities.md). `README.md#where-it-stands` and `README.md#maturity` still resolve, as summaries. Links to the old long text should point at `docs/status.md`.

### What has been run on a host (alpha.27), and what has not

On 15 December 2026 all four nodes were upgraded in place from alpha.26 and read with the alpha.27 client, and the administrator listener (issue 123) was read on each node before and after ([record](../docs/evidence/step-5/alpha27-host-run.md)). Each change also has tests that CI runs.

**Shown on a host.** The node images upgraded on four nodes with the runner recreated first and the node project second (runner 0.3 to 1.0 s, node stop 0.3 to 0.6 s, `compose up -d` 1.7 to 2.9 s), `readyz` at alpha.27 on each, schema 10 before and after, and the audit row count, tail sequence and tail hash, the member and installation counts, the public configuration hash and configuration digest and the backup lists the same as at alpha.26; three peers trusted both ways on each; on the one node that had them, two armed scheduled installations unchanged field by field; and the long-running workspaces keeping their container identifiers and start times. On one node the controller logged `signer unreachable at start; serving degraded until it answers` once at boot and the node read ready afterwards. **Not done in that run:** the host services (relay, egress proxy, hub, telemetry) were not rebuilt or restarted, so on a federating node `stratum-host.sh check` would report the relay as differing from `RELEASE_VERSION` (it was not run), and step 4 of "What you must do" under "Upgrading from `0.1.0-alpha.26`" above was deliberately skipped.

**The administrator listener, read on four nodes.** Before the upgrade, on all four nodes, a request to `/healthz` from the pod server's network namespace to the node's address on `node-pod` was answered (200) and the node's one listening row on port 7460 was the wildcard address. After it, on all four, the same request could not connect on any of the node's networks, the one listening row was a single address, and the published port on the host's loopback answered 200 and arrived on the `federation` network. The request also failed on `federation` and `node-edge` before the upgrade, so the change is on `node-pod`. Layouts read: the federation overlay alone (two nodes), the federation overlay with a local override that carries its own node `command` (one), and the federation overlay with the egress overlay (one). Docker Compose was 5.6.1, 5.7.0 and 5.8.1 on the hosts, so the 2.24.4 floor was never the limiting case. **Limits:** one `/healthz` request per network, sent from the host into the pod server's namespace; read about ten minutes after the upgrade; the base layout without the federation overlay, the pods-only profile, IPv6 on a node network and a Compose older than 2.24.4 were not covered.

**The override copy-and-edit, once.** On the one node with a local override, the upgrade script copied the override into the new release's deploy directory and changed `--listen 0.0.0.0:7460` to `--listen node-admin-listener:7460` in the copy (the script edits only the copy, so the old release's file is untouched). That was done by the script written for the run, not by `stratum-instance`, and the rollback was not exercised.

**`stratum-instance`, on one node of four.** The forum-tier node is the only one run through `stratum-instance`: its alpha.27 wrapper was installed (the old one saved), its `check` passed, the release's `admin_listener_problems` function printed nothing over its resolved configuration, and `node up -d` started the node. The `node up -d` output was cut to its last four lines, so whether it printed a warning is not recorded. The other three nodes are run with plain `docker compose` and the files their containers name, so the wrapper's refusal did not run on them; the upgrade script ran the same function over their resolved configuration before it stopped anything and it printed nothing. **The `REFUSED` path itself was not exercised on a host.** The post-upgrade command in step 6 of "To upgrade" above (`stratum-instance <instance> node config node | grep -A1 -e '- --listen$'`) was not run in that form: on the forum-tier node the script read the whole project's configuration and kept only the first match, which was another service's listener on port 7461, and on the other three the node service's resolved `--listen` was read from the Compose configuration, as `node-admin-listener:7460`.

Still not run on a host:

- **`stratum-deploy`**, at all: see above for what it does not do even in principle.
- **`stratum-host.sh node-daemon`** in any form, including `load-image`, and stage S3 of `stratum-deploy`.
- **The controller's refusals** for `HOST:PORT` (a name with no address, with more than one, or a non-loopback address without `--bind-private-network`), and `STRATUM_ALLOW_ADMIN_LISTEN`, and the `WARNING` and `REFUSED` lines of `stratum-instance` on a real instance file.
- **A rollback to alpha.26**, with or without a copied override.
- **The base layout without the federation overlay, the pods-only profile, a node network with IPv6, and a Compose older than 2.24.4.**
- **`stratum-host.sh check`** at alpha.27, and the host services at alpha.27 (relay, egress proxy, hub, telemetry were left as they were).
- **Any node on arm64.** All four nodes are x86-64.
- The items still unrun from alpha.26 stay unrun: see [alpha.26](#what-has-not-been-run-on-a-host-alpha26).


## Upgrading from `0.1.0-alpha.25`

`0.1.0-alpha.26` follows the alpha.25 host run ([record](../docs/evidence/step-5/alpha25-host-run.md)); the alpha.26 host run is [recorded here](../docs/evidence/step-5/alpha26-host-run.md). **No node image changes in behaviour.** The one source change in a node binary is a link-count conversion in the controller (`crates/stratum-controller/src/poddata.rs`) that is an identity on x86-64 and only matters on aarch64. The gate, signer, pod proxy, runner, egress, memory and federation crates have no source change since alpha.25, and neither have `stratum-node-core`, `stratum-node-config`, `stratum-store` or `stratum-hub`. What is new is on the client (the `stratum vault` commands), in one host script (the memory dump and restore fix), in an optional Compose overlay (pods-only), in an optional host unit directory (`deploy/gcpu`), and in a new, unpublished crate, `stratum-deploy`, that no node needs. **A node needs nothing from this release except the new tag.**

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in `stratum-store`, as it was in alpha.25). No route, body type, audit action or setting is added or changed on the node, and nothing in `stratum-node-core` or `stratum-node-config` differs from alpha.25 apart from the version. Rolling back to alpha.25 therefore needs no restore (take `stratum backup` as you would before any upgrade).

**What you must do.**

1. Rebuild the images at the new tag (every image is tagged with the version, so the Compose files name `0.1.0-alpha.26`). The rebuilt images behave as the alpha.25 ones do; they are rebuilt because the tag moved. `cargo install stratum-node-cli --version 0.1.0-alpha.26 --locked` for the client, which is where the new commands are. Either order works: an older client has no `vault` command, and an older node needs nothing for it.
2. **On a node that federates, rebuild and reinstall `stratum-relay` from the tag and restart `stratum-relay.service`**, although its source has not changed. `stratum-host.sh check` compares the relay binary's version with `deploy/host/RELEASE_VERSION` and fails on any difference, so a relay left at alpha.25 reports a failed item.
3. **A node that dumps its members' memory databases takes the fixed script.** `deploy/stratum-memory-backup.sh` is part of the release tree, so pointing the host at the new tree is the upgrade. See the next paragraph for what changed in its output.
4. Nothing in your settings, manifests, consents or instance files needs changing.

**The memory dump and restore script is fixed (issue #115, PR #116).** In alpha.25 `restore` exited 1 on every fresh volume, because one statement both tested for `public.memory_entries` and counted its rows, and Postgres resolves every relation a statement names before it runs any of it. The count is now two statements. Two details matter to a script that reads the output: when the count after a `dump` fails, the line says `rows_after_dump=unread` (it said `unavailable` for that case before, and `unavailable` now means only that the table does not exist yet); and `restore` and `count` now exit non-zero when the rows cannot be counted, where they used to print a row field and carry on. The by-hand restore route in the alpha.25 notes below is no longer needed with this release. The fixed script ran against a throwaway Postgres 17 in the alpha.25 drill (with the fix applied; [record](../docs/evidence/step-5/alpha25-host-run.md#alpha25-memory)); it has **not** been run against a real member's database.

**Still open from the alpha.25 host run.** [Issue #117](https://github.com/DreamLab-AI/stratum/issues/117): a restored node's signer has no backup recipients, so its first backup is refused with exit 19 until they are set again. [Issue #118](https://github.com/DreamLab-AI/stratum/issues/118): a resumed schedule does not make up missed runs, a refused replay leaves no trace, and `start` removes a stale staging directory. Neither is fixed in alpha.26.

**New member command: `stratum vault push|pull|sync|status|repair <dir>`** (Step 5, slice 5b). It mirrors a folder that a note editor such as Obsidian edits into the member's own pod under `vault/<name>/`, signed with the member's own key file through the gate like `stratum pod`. It is a client change only: no node, gate, route, configuration or schema change, no change to `stratum-node-core`, and no new dependency. An older client lacks the command; an older node needs nothing, because the command uses the pod routes the gate already forwards (`GET`, `HEAD`, conditional `PUT` and `DELETE` under the member's own pod). The member guide is [`docs/guides/vault-sync.md`](../docs/guides/vault-sync.md).

- **The pod holds a manifest and content-named blobs, not the notes by name.** `vault/<name>/manifest.json` maps real note names to `vault/<name>/blobs/<sha256 hex>`. A member's pod therefore has a `vault` container of 64-digit names, and each edit leaves the old bytes in the pod until the next push deletes them. A node's [backup](#back-up) holds all of it like any other pod data, and the manifest format (`stratum-vault-manifest/1`) is documented in [the client page](../docs/crates/stratum-node-cli.md#step-5b-additions-vault-sync). Members can list their own vault container; nobody else can, unless a member changes their pod's ACL.
- **Two new exit codes.** **69** from `vault push`, `pull`, `sync` and `repair`: the command completed, but a conflict was kept, a file was skipped or not sent, a path could not be applied, or `repair` could not rewrite a blob from the folder. Scripts that run `vault sync` should treat 0 and 69 as "finished" and read the report for 69. **70** from the same four commands: another vault command is already running on the folder (it holds `.stratum-vault/lock`); nothing was changed, and a script may wait and run the command again. `vault status` takes no lock.
- **Load on the gate.** The client paces itself to at most 8 requests a second, under the gate's default per-member limit of 10 a second (burst 20), so a first push of thousands of notes is slow, not refused. A node that lowered the per-member limit may answer 429 sooner; the client retries with a fresh signature.
- **Write limit.** A member's file over `limits.max_pod_body_bytes` (default 16 MiB) is skipped and named; the manifest (at most 8 MiB, about 38,000 notes) must fit the same limit, so a node with the limit set below 8 MiB refuses a large vault's manifest and the command says so. The pod server's own cap (50 MiB by default) is not lowered by Stratum.

**Optional and new, none of it needed by a running node.**

- **Pods-only profile.** `deploy/compose.pods-only.yml` is an overlay for a node that runs only pods (node, signer, gate and pod, with no jobs, applications, sessions or workspaces). It is used only when an instance file names it in `STRATUM_NODE_OVERRIDES`; a node that does not is unchanged. See [Pods-only profile](#pods-only-profile). **It has not been run on a host.** The guide says not to layer `compose.egress.yml` on it, and `stratum-deploy` refuses it together with the federation overlay too.
- **arm64.** The workspace builds and passes its tests on a native arm64 Linux runner in CI, and the node images build for `linux/arm64`. **No node has been run on an arm64 host** ([status](#arm64-aarch64-status)). The relay unit now notes the `aarch64-unknown-linux-musl` target.
- **`deploy/gcpu/`.** An optional unit, configuration and probe for an operator-only GPU hub. It is not part of a node and nothing in a node reads it. [Its README](gcpu/README.md) says what it is and what it assumes.
- **`stratum-deploy`, the guided host deployment (not published, not run).** A new crate, `publish = false`, that takes a fresh host towards a prepared one by driving `deploy/host/stratum-instance`. It is **not a working way to deploy a node yet**: it has never been run on a host (every test uses a fake host), it stops after the image stage (S5), it cannot deploy a small host (a build needs 4 GiB; archives can be loaded for the pods-only profile only, and pulling is refused), and it refuses the pods-only profile together with the federation or egress overlays. S3 (rootless Docker for the node account, by the new `stratum-host.sh node-daemon` command, which never changes a daemon the account already has) and loading archives into that daemon are written and tested against fakes and stubs only. The node start and the host half of the claim exist behind `--claim`, and the operator half is `stratum connect` in the client; the work plane is not built. Use the quick start and this guide to deploy a node as before. Contract: [guided deployment](../docs/expectations/guided-deployment.md); crate page: [`docs/crates/stratum-deploy.md`](../docs/crates/stratum-deploy.md).

**Library changes.** `stratum-node-cli` gains public items and changes none that existed: `VaultOptions`, `DEFAULT_VAULT_NAME` and the five `Session::vault_*` methods; `claim_check`, `claim_check_at`, `CheckedClaim` and `ClaimRefusal`, and `Session::claim_sign` (the client's read-only views and claim helpers were split from printing for a later terminal UI, with no change to what any command writes); and the exit codes `VAULT_ATTENTION` (69) and `VAULT_BUSY` (70). `stratum-node-core` and `stratum-node-config` have no source change since alpha.25. They are republished at alpha.26 anyway because `stratum-node-cli` depends on both at the exact workspace version, as at alpha.25; `stratum-hub` depends on no sibling crate and stays on crates.io at `0.1.0-alpha.23`. `stratum-deploy` is never published.

**Rolling back.** To alpha.25: no restore. The client loses the `vault` command, and the memory script returns to the alpha.25 behaviour, including the failing `restore` on a fresh volume.

### What has not been run on a host (alpha.26)

On 14 December 2026 all four nodes were upgraded in place from alpha.25 and read with the alpha.26 client, and `stratum vault` was run once against one live node as a test member ([record](../docs/evidence/step-5/alpha26-host-run.md)). Each change also has tests that CI runs.

**Shown on a host.** The node images upgraded on four nodes with the runner recreated first and the node project second (runner 0.3 to 1.0 s, node stop 0.3 to 0.7 s, `compose up -d` 1.6 to 3.5 s), `readyz` at alpha.26 on each, schema 10 before and after, and the audit row count, tail sequence and tail hash, the member and installation counts, the configuration digests and the backup lists the same before and after; two armed scheduled installations unchanged field by field, and the long-running workspaces keeping their container identifiers and start times. **Not done in that run:** the host services (relay, egress proxy, hub, telemetry) were not rebuilt or restarted, so on a federating node `stratum-host.sh check` would report the relay as differing from `RELEASE_VERSION` (it was not run), and step 2 above was deliberately skipped.

**`stratum vault`, run once.** Against one node, as a test member, with two folders standing for two computers: a first push of 3 notes, a pull into an empty folder, an unchanged push that sent nothing, a conflict kept as a `.conflict-<8 hex>.md` copy (exit 69), a rename that moved no data, a delete that propagated, a push from a folder that was behind refused with exit 31, and a clean-up to an empty vault; the node's audit chain did not move. **Limits:** 3 to 5 small notes only; both "computers" were folders on one host with one key file; the one file with a space in its name was not hashed (a fault in the test script), so its equality rests on the push and pull counts; exit 70, `repair`, `--include-obsidian-config`, the request pacing and the size limits were not exercised; an empty vault remains in that member's pod.

Still not run on a host:

- **`stratum vault`** beyond the one small run above: a vault of thousands of notes, two real machines, exit 70, `repair`, `--include-obsidian-config`, the pacing and the size limits. The rest of slice 5b is checked by unit tests against an in-memory pod and by end-to-end tests with the real client, gate and pod server on loopback ([`docs/expectations/step-5.md`](../docs/expectations/step-5.md), VS1 to VS39).
- **`stratum-deploy`**, at all: see above for what it does not do even in principle.
- **The pods-only profile.** The overlay was resolved by a real Docker Compose once, in CI; no node was started with it.
- **Any node on arm64.**
- **The fixed `deploy/stratum-memory-backup.sh`** against a real member's database, and the fixed restore on a node's own volume rather than a throwaway one.
- **`deploy/gcpu/`.**
- **Any node on arm64**, and `stratum-host.sh check` at alpha.26 (the host services were not rebuilt in the host run).

## Upgrading from `0.1.0-alpha.24`

`0.1.0-alpha.25` follows the alpha.24 host run ([record](../docs/evidence/step-4f/alpha24-host-run.md)) and carries the first changes of Step 5, slice 5a (restore and recovery: [`docs/expectations/step-5.md`](../docs/expectations/step-5.md)). It makes a restored node's hold cover inbound federation and end only when the administrator releases it, makes relay subscriptions respect `federation.egress_enabled`, adds `stratum federation release-hold`, `stratum backup list` and `stratum backup delete`, ships a script and a guide for dumping and restoring the members' memory databases, and stops the provisioning script leaking a member's memory password into the Postgres log. **Two of these change behaviour on a node that federates; read them first.** Nothing in this release has been run on a host: see [What has not been run on a host](#what-has-not-been-run-on-a-host-alpha25) at the end of this section.

**Two behaviour changes. Read both before you upgrade a node that federates.**

- **Relay subscriptions now respect `federation.egress_enabled`.** A node with it `false`, a `--federation-ca-file` and a trusted peer that may send to it used to dial that peer's relay and take inbound messages anyway, although the setting is documented as whether the node may open outbound federation connections. It no longer does: with egress off the controller opens no relay connection of any kind, and turning egress on starts the subscriptions within about two seconds. **A node that relied on receiving with egress off stops receiving.** Check each node's setting before upgrading (`stratum config show`, `federation.egress_enabled`); a node that should receive needs it `true`.
- **A configuration apply no longer ends a new restore hold.** A restore made by this release holds the node until the administrator runs `stratum federation release-hold` (below). Any apply used to end the hold, so a routine change during recovery re-armed federation without saying so. A node restored before this release, with no apply since, stays held and is ended by an apply or by the release as before; a node already released by an apply is not held again by the upgrade.

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in `stratum-store`, as it was in alpha.24), so rolling back to alpha.24 needs no restore (take `stratum backup` as you would before any upgrade). A `node.restored` record written by this release carries one more detail field (`hold = until_release`); a rollback to alpha.24 reads it as an ordinary restore, which an apply ends. The new audit actions `node.restore_released` and `backup.deleted` are reserved names an older node does not write. The wire changes are additive: new routes and new body types, with no change to an existing one.

**What you must do.**

1. Rebuild the images at the new tag (every image is tagged with the version). `cargo install stratum-node-cli --version 0.1.0-alpha.25 --locked` for the client. Either order works: an older node answers the new routes 404, and an older client has no new command and prints no hold line.
2. **On a node that federates, check `federation.egress_enabled` first** (the first change above). Nothing else in your settings, manifests or consents needs changing.
3. A node that wants its members' memory in a restore must run the new dump after each backup (below). A node that does not changes nothing.

**The restore hold now covers inbound federation.** A held node used to refuse to send and to answer, but it still dialled each trusted peer's relay and committed what it was sent, so a restored node and the live one could take the same wraps. While held, the controller opens no relay connection (no publish, no subscription), drops an inbound wrap before the signer is asked to open it (no inbox, deduplication or audit row), queues no federated message and answers no memory request. A peer asking a held node for memory is no longer counted as `memory_grant.refused` with reason `egress`: the wrap is dropped unread, so nothing is written (MG18 in [the Step 4e contract](../docs/expectations/step-4e.md), as amended there).

**New command: `stratum federation release-hold`** and its route `POST /api/v1/restore/release` (administrator-signed, with an `operation_id`, one `node.restore_released` audit record, a resend answered from the store, 409 on a node that is not held). `stratum status` prints `restore hold: ON` on a held node. The procedure, what the hold stops and what the release cannot check are in [Restore](#restore). **The release cannot tell whether the original node is still running; stopping it first is your duty.**

**New commands: `stratum backup list` and `stratum backup delete <name>`**, and their routes `GET /api/v1/backups` and `POST /api/v1/backups/delete` (administrator-signed; the delete has an `operation_id`, asks first, writes one `backup.deleted` audit record, answers a resend from the store, is 404 for an unknown name and 409 while a backup runs). Backups used to pile up in the state volume with no way to remove them from the client. Deleting is permanent: copy a backup off the node first. A bare `stratum backup` still makes a backup. Details are under [List and delete backups](#list-and-delete-backups). An older node answers both routes 404.

**Memory databases and host files in the restore guide.** New: `deploy/stratum-memory-backup.sh` (`dump`, `restore`, `count`; shellchecked, with a CI test using a fake `docker` and `age`), and the sections [Back up the members' memory databases](#back-up-the-members-memory-databases), [Restore the members' memory databases](#restore-the-members-memory-databases) and [Host files a full restore needs that no backup holds](#host-files-a-full-restore-needs-that-no-backup-holds). `stratum backup` still does not read the memory Postgres.

**Provisioning no longer lets the server log a member's memory password (issue #110).** `deploy/stratum-memory-provision.sh` turns off statement, failing-statement, duration, sampled-transaction and error-detail logging, statement statistics and activity display, and `psql`'s own echo and error context, in the same `psql` session before the password line, and stops if a setting is refused. See [Back up the members' memory databases](#back-up-the-members-memory-databases).

**Library changes.** `stratum-node-core` gains six public types, all new: `ReleaseHoldRequest` and `ReleaseHoldResponse`, and `BackupEntryView`, `BackupList`, `DeleteBackupRequest` and `DeleteBackupResponse`. No existing type changes, so code that builds an existing one with a struct literal needs no edit. `stratum-node-config` and `stratum-hub` have no source change since alpha.24. `stratum-node-config` is republished at alpha.25 anyway because `stratum-node-cli` depends on it at the exact workspace version, as at alpha.24; `stratum-hub` depends on no sibling crate and stays on crates.io at `0.1.0-alpha.23`. The unpublished `stratum-store` gains `RestoreHold` and `Store::release_restore_hold`.

**Rolling back.** To alpha.24: no restore. The restored-node hold then ends on an apply again, an older client has no release or list command, and the new routes answer 404. A node that relay-subscribed with egress off before alpha.25 does so again.

### What has not been run on a host (alpha.25)

On 14 December 2026 all four nodes were upgraded in place from alpha.24 and read with the alpha.25 client, and the restore, backup and memory-backup changes were run on a throwaway pair of nodes with no route out ([record](../docs/evidence/step-5/alpha25-host-run.md)). Each change also has tests that CI runs.

**Shown on a host.** The restore hold: no relay handshake and no federation audit record while held, `stratum federation release-hold` writing one record with the first relay connection 0.4 s later, and a second release refused with exit 14 ([results](../docs/evidence/step-5/alpha25-host-run.md#alpha25-results)). `stratum backup list` on all four real nodes (0, 1, 1 and 5 backups, every one verifying), and `stratum backup delete` on the scratch nodes (one audit record, a resend answered without a second). The restored node's membership, pod read, audit chain, secrets marked `missing` and scheduled job after the owner's `resume`. The memory provisioning script's log protection (the server log and its own output only).

**Partly.** The refusals of `backup delete` (malformed names, links, unknown names), FR19 (one message each way after the release, a replayed wrap not shown), and the search for planted secret values (four values and key patterns not found, a fifth test value reached two of the run's own evidence files, and was removed). See the record for each row.

**The memory dump and restore script fails as released.** In alpha.25 `restore` exits 1 on every fresh volume ([issue #115](https://github.com/DreamLab-AI/stratum/issues/115)); [PR #116](https://github.com/DreamLab-AI/stratum/pull/116) fixes it and is not in the alpha.25 tag. With the fix, a restore of two members onto a fresh volume gave the same rows, extension, `hnsw` index and similarity result on a throwaway Postgres. Until a release carries it, restore by hand: provision, decrypt once to nowhere, then pipe the decrypted dump to `pg_restore --single-transaction`.

**Not shown on a host.**

- **The in-place restore of a live node** (FR24).
- **The replay clause of FR19**: a replayed wrap refused.
- **A federated memory read** under a restored grant.
- **The subscription rule with egress off** on a real node. All four real nodes have `federation.egress_enabled` on, so the change altered nothing there.
- **The tenant-side slot rules** beyond a kept slot and a quarantined one, and the refusals of `backup delete` for non-administrators and reused operation identifiers.

Defects found: [#115](https://github.com/DreamLab-AI/stratum/issues/115) (memory restore), [#117](https://github.com/DreamLab-AI/stratum/issues/117) (a restored node's signer has no backup recipients) and [#118](https://github.com/DreamLab-AI/stratum/issues/118) (a resumed schedule does not make up missed runs, a refused replay leaves no trace, and `start` removes a stale staging directory).

## Upgrading from `0.1.0-alpha.23`

`0.1.0-alpha.24` follows the alpha.23 host run ([record](../docs/evidence/step-4f/alpha23-host-run.md)) and issues #89, #90 and #93. It adds no command. It makes the three host services that bind a socket refuse a second instance, says in the gate and controller logs why a session stream ended, resets a client that stops reading a session stream, tells an operator when the session ceiling is far ahead of the clock, lets a member read whether the workspace worker was reused, ships a unit and a version check for the federation relay, and makes a client retry a start hold only on an explicit marker. It was run on four nodes and, in part, on a throwaway node on a real host ([record](../docs/evidence/step-4f/alpha24-host-run.md)); what was not run is listed in [What has not been run on a host](#what-has-been-run-on-a-host-alpha24-and-what-has-not) at the end of this section.

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in `stratum-store`, as it was in alpha.23), so rolling back to alpha.23 needs no restore (take `stratum backup` as you would before any upgrade). New files are only the lock files below, which an older binary ignores. The wire changes are additive: the `Stratum-Hold` response field and `reused` in the attach answer. There is no wire change between the runner and the controller that needs an order: the runner already answered `reused` on its socket at alpha.23, so a controller of either version reads a runner of either version. Upgrade the runner before the controller and the node project after it, as before.

**What you must do.**

1. Rebuild the images at the new tag (every image is tagged with the version). `cargo install stratum-node-cli --version 0.1.0-alpha.24 --locked` for the client.
2. **Upgrade every gate before any client.** An alpha.24 client retries a pod write against a gate's start hold only when the 503 carries the new `Stratum-Hold: start` field, and an alpha.23 gate does not send it. A member whose client is alpha.24 and whose gate is still alpha.23 gets the start-hold 503 as a final answer and runs the command again, as at alpha.21. An alpha.23 client still retries against an alpha.24 gate, because the body it reads is unchanged.
3. **Stop the old process before the new one starts, for the three services that now lock:** `stratum-memory`, `stratum-egress-proxy` and `stratum-sidecar-relay`. **For this upgrade the new binary will not refuse.** The process you are replacing is alpha.23, which never takes the lock, so an alpha.24 binary started beside it finds the lock free, removes the socket and binds, which is exactly the failure of issue #93 (the old process keeps running, unreachable). A systemd `restart` stops the old process first and needs nothing more; if you start the new one by hand, stop the old one first. From alpha.24 onward a second instance started beside a running alpha.24 one exits with status **75** (`EX_TEMPFAIL`) and the message `refusing to start: <lock file> is held ...`, having touched neither the socket nor the running process. The protection holds only between alpha.24 binaries.
4. **Install the federation relay unit and rebuild the binary** if the node federates (below). Nodes without federation need nothing.
5. Nothing else in your settings, manifests or consents needs changing.

**One instance per socket (issue #93).** A second `stratum-memory`, `stratum-egress-proxy` or `stratum-sidecar-relay` used to remove whatever sat at the socket path and bind its own, then remove it again on exit, which left the first instance running and unreachable. Each now takes an exclusive `flock` before any socket path is touched and removes a socket only while it holds the lock. The lock files are empty, mode 0600 and never removed: `<socket>.lock` beside the memory socket, beside its grant socket and beside the proxy socket, and `<socket dir>/.sidecar-relay.lock` for the relay (one lock for the directory). A lock file left behind by a process that died blocks nothing; only a live holder does. **The exception is a lock file owned by root in a directory where an unprivileged account runs the service:** if root once ran the service there, the file is root-owned at mode 0600, and a later start as the unprivileged account fails with a permission error and exit 1 (not 75) until the file is removed or its owner changed (seen on a host; [the host README](host/README.md#one-instance-per-socket-lock-files-and-exit-status-75) describes it). `stratum-memory` takes the lock before it opens its database. The gateway uses the same code and still exits 1 where these exit 75. The code is the new unpublished crate `stratum-instance-lock`; `stratum-hub` keeps its own copy because a published crate cannot depend on an unpublished one.

**Session streams: what the logs now say, and a client that stops reading.**

- The controller's `workspace session stream closed` line carries `reason`: `client_closed`, `runner_ended`, `client_write_timeout`, `runner_write_timeout`, `owner_revoked`, `revocations_lost`, `shutdown`, `protocol_error` or `upgrade_failed`. The runner logs one `workspace session relay closed` line with `reason`: `pty_ended`, `controller_closed`, `controller_write_timeout`, `controller_write_failed`, `pty_write_timeout`, `pty_write_failed` or `protocol_error`. No ticket, key or payload is logged.
- **The gate's request log decision for a session stream changes.** `session_stream_upgraded` is gone. A finished stream is logged as one of `session_stream_closed`, `session_stream_client_stalled`, `session_stream_client_never_closed` or `session_stream_client_gone`, and `bytes_in` and `bytes_out` now include the stream. Anything that matched on the old name must be changed.
- **The gate now resets a client that does not read.** A quiet terminal still stays open for hours (there is no idle deadline), but every write to the client must make progress within 10 seconds, and once the controller has ended the stream the client has 10 seconds to close its side. A client dropped for either reason is reset, not closed politely. **Known limit on a rootless deployment ([issue #103](https://github.com/DreamLab-AI/stratum/issues/103)): that reset does not reach the client's connection:** the gate logged `session_stream_client_stalled` about 16 seconds after a client stopped reading, but the client's connection stayed established at the rootless port forwarder, holding undelivered output, for as long as the client stayed stopped (134 seconds were observed). The reset is true at the gate's own socket per its log and code and was not observed end to end, so the member-visible hold is not fixed on a rootless deployment ([issue #103](https://github.com/DreamLab-AI/stratum/issues/103)). This is a behaviour change on an authenticated stream: a client network that is down for 10 seconds or more while the session is writing is cut by the gate where the controller's buffering (about 200 KiB) would have held it much longer. The member runs `stratum attach` again and tmux keeps the session. The reasoning is in [the gate page](../docs/crates/stratum-gate.md).

**A session ceiling far ahead of the clock.** The controller still trusts the `session-ceiling` file as it is. At start it now logs a warning when the value is more than 180 seconds ahead of the start time, naming the file, the gap in seconds and the remedy. While the value is more than 180 seconds ahead of the clock, the 503 that attach gets says the ceiling is ahead of the clock instead of "only just started". **Remedy:** stop the controller, delete the `session-ceiling` file in its state directory, start it, and expect the first attach to wait about a minute (the [alpha.23 notes](#upgrading-from-010-alpha22) below). 180 seconds is the longest `stratum attach` waits. Other wording changes: the release and wipe 409 now says the operation id was already used for a different request, by another member, or in an earlier membership (same status and code), and the reasons given for an unusable ceiling file are accurate. `removal_grace_days = 0` leaves a 120 second grace (`MIN_PURGE_GRACE`); the purge text now says so.

**`reused` in the attach answer.** `POST /api/v1/sessions/attach` carries `reused`: `true` when the member's workspace worker was kept, `false` when it was started or replaced for this attach. A node that does not say (alpha.23 or earlier) leaves the key out, and a client reads that as unknown, never as `false`. `stratum attach` prints one line to standard error before the stream, `workspace worker: reused` or `workspace worker: new (started or replaced for this attach)`, and nothing when the node did not say. **A library change:** `AttachTicketResponse` in `stratum-node-core` gained the public field `reused: Option<bool>` and the struct is not `#[non_exhaustive]`, so code that builds one with a struct literal must add it.

**Enforcement after a restart (issue #89) and federation start order (issue #90).**

- A suspension read `enforcing` for about 310 seconds after a controller restart. That is intended: the pod proxy a previous process replaced may still hold a lease, and the restart does not shorten the interval, so nothing was ever reported enforced early. What changes is the message: when `member suspend --wait` runs out, it names the part still pending (`authorisation`, `keys` or `work`) and, for `authorisation`, says the proxy's restart window may be the reason. A node without work keeps the gate wording.
- The federation subscriptions start only after the signer has answered, waiting at most 60 seconds (the wait and how it ended are logged). A gift wrap whose unwrap fails because the signer is unavailable is now held and retried with a capped backoff instead of dropped, and committed once. A wrap the signer keeps failing on while it answers everything else is dropped after two answered probes (worst case about 50 seconds of delay for the wraps behind it), logged as "the signer answers but not for this wrap; dropped inbound federation gift wrap". Every other failure still rejects the wrap.

**The federation relay is now a shipped host component.**

- **Install the unit.** `deploy/host/stratum-relay.service` is new: until now no unit for `stratum-relay` was shipped, and a node ran whatever build an operator had once copied. On a node that federates, build the relay from the tag (`cargo build --release --target x86_64-unknown-linux-musl -p stratum-federation --bin stratum-relay`), install it as `/usr/local/bin/stratum-relay` (root-owned, mode 0755), and follow [Federation relay](#federation-relay) to install the unit. A relay you already run by hand or under your own unit can move to the shipped unit in the same maintenance: stop the old one, start the new one, and peers reconnect by themselves. On an arm64 host use `aarch64-unknown-linux-musl` in place of `x86_64-unknown-linux-musl`.
- **`stratum-relay --version` now works**, printing `stratum-relay <version>`. A build from before alpha.24 rejects the flag.
- **`stratum-host.sh check` reports the relay (item 10).** It runs `/usr/local/bin/stratum-relay --version` (override with `--relay-bin` or `STRATUM_RELAY_BIN`) as the tenant user, with a timeout, and compares the answer with the version in `deploy/host/RELEASE_VERSION`, the one-line file shipped beside `stratum-host.sh` (it must be root-owned, a regular file and not writable by group or others). `--release-version` (or `STRATUM_RELEASE_VERSION`) overrides it. **The release step bumps `deploy/host/RELEASE_VERSION`**; `stratum-host-test.sh`, which CI runs, fails if the file differs from the workspace version in `Cargo.toml`. Install `RELEASE_VERSION` with the script. A different version, a build too old to know `--version`, a symbolic link, a binary not owned by root or writable by group or others all **fail** the item, and the message says to rebuild and replace the binary. No relay at the path is reported as `SKIP` and does not fail. If the file is absent, a symbolic link, not root-owned, writable by others or not a version, and no flag is given, the item prints an `INFO` line with the installed version and the reason, and compares nothing: that is not a pass. The check never starts or stops anything.

**A hold on a write is marked.** The gate sets `Stratum-Hold: start` on the 503 it returns for a write inside its start hold, and on no other response. A pod server's own copy of the field is dropped by the pod relay. The client's retry now matches a 503 with `Retry-After` and that field, and nothing else, so a pod server's own 503 (which may follow an applied write) is no longer retried by mistake. See step 2 above for the upgrade order.

**Hygiene, no action.** Test addresses in `crates/` now use only documentation and loopback-style ranges, and a provenance note sits beside the NIP-44 test vectors.

### What has been run on a host (alpha.24), and what has not

Run on 13 December 2026 on four nodes and on a throwaway second node beside the multi-user node ([record](../docs/evidence/step-4f/alpha24-host-run.md)). All four nodes now run alpha.24 with the audit chain unbroken.

- **Run, passed:** PM31's `reused` read through the alpha.24 client (new, reused, new after a drift in a new container, reused); issue #89's `--wait` message after a real controller restart; issue #93 under systemd as root (exit 75 by hand and as a unit for the egress proxy, the sidecar relay and the memory service, a stale lock restarting, the proxy replaced on the real node); the relay unit moved to the shipped layout on two hosts, and `check` item 10 (PASS, FAIL on a version mismatch, INFO from a release tree the node user unpacked); the far-ahead ceiling warning and its remedy; the start order of the federation subscriptions (issue #90, first half).
- **Run, partly:** the gate's reset of a stalled client. The gate's side was seen in its log (about 16 seconds), but on a rootless deployment the client's connection was not reset (see above and [issue #103](https://github.com/DreamLab-AI/stratum/issues/103)).
- **Not run on a host:**
  - **Issue #90's held-wrap half:** a wrap held while the signer is down and committed once (covered by tests in CI).
  - **PM31 with a real member's worker** on a real node.
  - **A federated message end to end** after the relay was moved to the shipped unit.
  - **A stalled client's reset seen at the client on a path with no port forwarder.**
  - The sidecar relay and the memory service as host services on the multi-user node (they do not run there as host services).
- **Findings from the run, open:** [#103](https://github.com/DreamLab-AI/stratum/issues/103) (the forwarder keeps a stalled client's connection), [#104](https://github.com/DreamLab-AI/stratum/issues/104) (the federation start wait ends at the next signer call by something else, not when the signer returns) and [#105](https://github.com/DreamLab-AI/stratum/issues/105) (`stratum attach` shows its generic start note for 180 seconds against a ceiling that is ahead of the clock).

Known limits that remain are listed in the release notes and in the [review record](../docs/reviews/2026-12-external-review.md).

## Upgrading from `0.1.0-alpha.22`

`0.1.0-alpha.23` is a hardening release that follows a third outside review of alpha.22 (see [the record](../docs/reviews/2026-12-external-review.md#third-review-gpt-63-astra)). It changes no feature and adds no command. It makes the single-use rule for attach and stream requests survive a controller restart, bounds the controller's and the runner's writes on the terminal relay, retries a failed enforcement scan, binds wipe and release operation ids to the membership generation, makes worker reuse compare tmpfs sizes and the open-file limit, bounds the federation relay and its client, adds `CAP_KILL` to the hub unit, and makes the host scripts refuse unsafe slot directories and read their installer inputs once. Most of it is checked by tests and by reading the code, not on a host: see [What has not been run on a host](#what-has-not-been-run-on-a-host-alpha23) at the end of this section.

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in both releases), so rolling back to alpha.22 needs no restore (take `stratum backup` as you would before any upgrade). One file is new: `session-ceiling` in the controller's state directory (below). An alpha.22 controller does not know the name and only lists it as an unexpected entry at start; it does not refuse to start. **If you roll back and then upgrade again, delete `session-ceiling` before the second start**: alpha.22 does not update it, so a file left from the first alpha.23 run can be lower than the signed time of requests alpha.22 accepted in between, and the new controller would trust that lower number; with no file it fences on its start time instead. There is no wire change between the runner and the controller; either order parses.

**What you must do.**

1. Rebuild the images at the new tag (every image is tagged with the version; this covers the node, runner, gate and report images, and the harness image only if you build it). **Upgrade the runner (the tenant project) before the controller (in the node project)**, as before, then the node project, in the order of [the alpha.18 upgrade](#upgrading-from-010-alpha18). `cargo install stratum-node-cli --version 0.1.0-alpha.23 --locked` for the client: **members need the new client** (see the session routes below). All four Dockerfiles now start with `# syntax=docker/dockerfile:1.29.0@sha256:...`, so a build pulls that frontend image by digest from Docker Hub (or your mirror) before it builds; a build host that cannot reach the registry for it fails at the first line. Refresh the digest with the base images.
2. **Before upgrading a node whose workspace workers must survive, run the check below.** A running worker is now also recreated, at its member's next attach, when its tmpfs sizes or its open-file limit differ from the runner's configuration (see "Worker reuse"). Do not change `STRATUM_WORKSPACE_IMAGE` or the workspace sizing flags in the same upgrade.
3. **Expect the first attach after the upgrade to wait.** The new controller starts with no `session-ceiling` file, so for that one start it refuses session requests signed at or before its start time plus 60 seconds: about 61 seconds, or up to about 121 seconds for a client whose clock runs a minute slow. The alpha.23 client waits it out (below). The same applies after a restore. On the multi-user node the first attach after the upgrade was answered 503 with `Retry-After: 53` and was accepted 53.4 seconds later, 61.6 seconds after the controller started.
4. **Replace the federation relay binary, and install the hub unit and `stratum-host.sh`.** The federation relay is a separate host binary, `stratum-relay`, built from `stratum-federation` (`cargo build --release --target x86_64-unknown-linux-musl -p stratum-federation --bin stratum-relay`). Its source changed in alpha.22 (handshake, idle, connection and subscription limits) and again in alpha.23, **this guide never named it, and no unit for it is shipped**, so a node that never replaced it runs none of the relay limits (on the multi-user node it was an alpha.6 build that had run unchanged through every upgrade). Replace the binary and restart the unit; peers reconnect by themselves (four connections were back within 2 seconds on the node where it was done, [record](../docs/evidence/step-4f/alpha23-host-run.md#alpha23-check4)). **Do the relay before, or with, the controllers that subscribe to it.** That order was not itself tested (on the node where this was run the controller was upgraded first); it follows from what was observed there: an alpha.23 controller subscribed to a relay older than alpha.22 reconnects every 360 seconds while no federation traffic flows, because it ends a subscription to a relay that has been silent that long and an older relay sends no pings; each reconnect replays the relay's stored history. The egress proxy, the sidecar relay, the hub and the telemetry binary are the alpha.22 sources and need no new binary. The other host changes are the hub unit and `stratum-host.sh`; roll them out in the order of "Host units and scripts" below. On an arm64 host use `aarch64-unknown-linux-musl` in place of `x86_64-unknown-linux-musl`.
5. **Check the slot directory layout before the next `add-slots` or `check`** (below): a layout that passed at alpha.22 can be refused now.
6. Nothing else in your settings, manifests or consents needs changing.

**Sessions and the terminal relay.**

- **Session requests are fenced across a controller restart (`session-ceiling`).** The attach and stream replay set is memory only, so a restart used to forget every event id: a captured attach and stream pair whose signatures were still fresh could be replayed after it. The controller now keeps a file, `session-ceiling`, in its state directory (the state volume, beside `stratum.db`): a decimal number and a newline, the highest signed time of any session request it has accepted, rounded up to 10 seconds. It is written (temporary file, `fsync`, rename, `fsync` of the directory, mode 0600; seen on a host as a regular file of 11 bytes, mode 0600, at `<state volume>/state/session-ceiling`) before the ticket or the upgrade is answered, and only when a request exceeds the stored value, so a busy node writes about once in 10 seconds of signed time. After a restart a request signed at or before the stored number is refused with **503 `busy` and a `Retry-After`** (the seconds until a request signed now would be newer); a newer request is accepted at once. The host clock at the restart does not matter, so a clock stepped back across the restart cannot reopen the window. In practice a correctly clocked client waits nothing, or at most about 10 seconds; one whose clock is a minute ahead raises the number a minute ahead, and the wait after the next restart is then up to about 70 seconds.
- **The file is not in a backup.** `stratum backup` copies the database only. A restored node has no file, so it falls back as below for its first start.
- **An unusable file falls back to the start time for that start.** A file that is missing, unreadable, not a regular file owned by the controller with mode 0600, a symbolic link, or not a decimal number above zero and one newline, is not trusted: the controller fences on its start time plus 60 seconds (the verifier's clock tolerance) for that start, logs a warning ("the session ceiling file is unusable; fencing on the start time instead"; a plain first start with no file logs nothing) and writes the file afresh. That fallback is exact only while the clock does not step back across the restart. It is never "no fence".
- **A file far ahead of the clock locks sessions out, and the start now says so (from alpha.24).** A readable value is trusted whatever the start time is, so a value far in the future (the usual cause: the host clock ran ahead while a session request was accepted and was then corrected; the number stays ahead by the same amount and bites at the next controller start) makes every attach answer 503 `busy` with a `Retry-After` as long as the gap, and `stratum attach` gives up after its three-minute budget. At start the controller logs a warning when the value is more than 180 seconds ahead of its start time (an ordinary one is at most about 90 seconds ahead), naming the file, how far ahead it is and the remedy; the 503 then says the session ceiling is ahead of the clock instead of "only just started". **To recover: stop the controller, delete `session-ceiling` in its state directory, start it.** The first attach after that waits the usual 60 seconds or so. Deleting the file while the controller runs changes nothing.
- **If the file cannot be written** (a full or read-only state volume, or a directory in its place), the controller logs "the session ceiling file could not be written" and answers **500** to the attach or stream request it was recording; at start it logs that session requests are refused until it can be written. Nothing else stops. Fix the volume and the next request writes the file.
- **`stratum attach` waits.** On a 503 `busy` with a `Retry-After` on the attach request, the alpha.23 client prints one line to standard error ("the node has only just started; waiting for it, then trying again"), waits (each wait at least 1 second and at most 30), signs the request afresh and tries again, for at most three minutes in all. The gate's own 429 and any other 503 on the attach request are not waited out; the wait has its own budget, which those retries cannot use up. **An older client fails once in that window**: the alpha.22 client sends no retry for it and reports the 503 as an error (exit 21, with the node's message "the node has only just started; sign the request again in a moment"). Run it again after the number of seconds the node named. A client that is not the `stratum` CLI (the browser front page has no session client in this repository) must handle 503 `busy` with `Retry-After` on `POST /api/v1/sessions/attach` by signing a new request after that time. The gate passes the controller's 503 and its `Retry-After` on to the client unchanged: shown once on a host, on one node ([record](../docs/evidence/step-4f/alpha23-host-run.md#alpha23-check1)). **A request replayed after a restart keeps getting 503 with a `Retry-After`** for as long as its signature is otherwise valid, although waiting cannot make that same request succeed: a client must sign afresh, as the message says ([record](../docs/evidence/step-4f/alpha23-host-run.md#alpha23-check2)). On that node a byte-identical captured request was refused 503 after a restart (it was accepted again on alpha.22's memory-only set), and a fresh request waited 5 seconds.
- **A write from the controller to the runner is bounded.** Terminal input, a resize and the closing end-of-stream frame towards the runner now have deadlines (10 seconds for input and resize, 2 seconds for the end of stream), and a suspension, removal, cancellation or shutdown cancels a write that is waiting. A write that does not finish drops the runner socket without a further frame. Before, a runner whose terminal took no input could hold the controller's write, and so the revocation that should close the stream. A revocation in the middle of a write gives the client a dropped connection, not a WebSocket close.
- **The runner's relay pumps each direction on its own, and every write is bounded at 10 seconds.** A pseudo-terminal that stops reading its input no longer stops its output being drained, and a frame header that arrives in pieces is read whole (it could be corrupted when output became ready in between). **What a member sees:** a program that does not read its terminal input for more than 10 seconds while input is sent (a large paste into a program that is busy, a hung command) ends the stream; the member's tmux session continues in the worker, and `stratum attach` reconnects to it. Both ends are still pumped by one task in the controller, so this limit is a bound, not a separation. Whether the `tmux attach` client of the ended exec exits at once or lingers until its terminal reports a hangup has not been observed on a host.
- **Session names:** the true grammar is stated in the client's usage error and the docs: 1 to 32 characters, lowercase letters, digits, `-` or `_`, starting with a lowercase letter or digit. A name that is refused now was refused before.

**Enforcement and operation ids.**

- **A failed enforcement scan is retried.** The enforcement worker scans the whole store at start and after an event overflow. A scan that cannot read the store used to log "retrying" and lose the work: a removed or suspended member's worker could run on until another event found it. The scan is now kept owed and retried with the existing backoff (5 seconds, doubling to 60 seconds), whether or not anything is queued, and cleared only by a scan that succeeds. The "stopping" status is unchanged and no proof is invented.
- **Release and wipe operation ids are also bound to the membership generation.** An id that finished a wipe of a member's slot in an earlier generation of that member now answers **409 `conflict`** while the member holds a slot again in any state but `free`, including `wipe-workspace` sent without a slot. Only the exact signed request that finished the operation still gets the stored answer. Fingerprints and the schema are unchanged, so rows stored by alpha.22 read as before. **The slot-named route `POST /api/v1/workspace/slots/{slot}/wipe` names no member and keeps its older rule**: a finished wipe resent for the same slot is answered from the store even after the slot was quarantined again (it is documented and pinned by a test; it is the same class of stale answer).

**Worker reuse.** At alpha.22 a running workspace worker was kept at the next ensure when its image, memory, swap, pids and CPU limits, mounts and identity matched. From alpha.23 it is kept only when, in addition:

- `HostConfig.Tmpfs` has the same three targets with the same option sets. The runner sends `/tmp` as `size=<n>,nosuid,nodev,uid=65532,gid=65532,mode=0700`, where `<n>` is `--workspace-tmp-bytes` capped by `--max-tmp-bytes`; `/run/tmux` as `size=16777216,noexec,nosuid,nodev,uid=65532,gid=65532,mode=0700`; and `/home/stratum` as `size=<--workspace-home-bytes>,nosuid,nodev,uid=65532,gid=65532,mode=0700`. Options are compared as sets and `size=` as bytes, so order and spelling (`1m` against `1048576`) never count as a change. Raising `--workspace-tmp-bytes` above `--max-tmp-bytes` is no change.
- and only when the runner runs with `--workspace-nofile` greater than 0: `HostConfig.Ulimits` holds a `nofile` entry with soft and hard both equal to the flag. With the flag unset the open-file limit is the daemon's own and is not compared.

Any difference recreates the worker at its member's next attach (it ends the member's tmux sessions once); a runner restart alone does not. The strings above are what alpha.22 already sent (a test pins them), so an alpha.22 worker made with an unchanged configuration compares equal and is kept. **Pre-upgrade check, on the tenant daemon, for each worker that must survive:**

```sh
docker inspect -f '{{json .HostConfig.Tmpfs}} {{json .HostConfig.Ulimits}}' <worker>
```

Compare the three tmpfs strings with the values the runner's flags give (the `/tmp` size to compare with is `--workspace-tmp-bytes` capped by `--max-tmp-bytes`: two inspected workers had 1 GiB under a 16 GiB flag and a 1 GiB ceiling, which is equal, not a change), and, if you set `--workspace-nofile`, look for `{"Name":"nofile","Soft":<n>,"Hard":<n>}`. If they differ, expect that member's worker to be recreated at its next attach. **Two limits remain.** Removing `--workspace-nofile` is not detected (a worker made with the flag keeps its explicit limit until it is recreated for another reason), because a daemon's own default ulimits can also appear in the inspect output. And the comparison assumes a Moby-compatible daemon that echoes `HostConfig.Tmpfs` as it was sent (the job identity check already depends on that): an engine that rewrites the option strings, such as the Podman compatibility API, which adds `rw` and `rprivate`, would make every worker look changed and recreate it at every ensure. A read-only `docker inspect` of two alpha.22 workers on a rootless Moby daemon (13 December 2026) showed the three tmpfs strings echoed exactly as sent and `Ulimits` of `[{"Name":"nofile","Hard":1048576,"Soft":1048576}]` with `--workspace-nofile=1048576`, so the Moby assumption holds for that daemon. Reuse across the upgrade (`reused: true`, same container id) has not been run.

**Federation relay.** The relay and its client are bounded further. All the rules below are per connection and are in the table.

- **Every frame written to a client** (an event, `EOSE`, `OK`, a ping, a pong) has a write deadline of 10 seconds (`RelayLimits::write_timeout`); a client that does not read is dropped when it passes. Before, a pong or a close could wait without a limit and hold a connection permit past the idle limit. A `CLOSE` is best effort for at most 1 second, then the transport is dropped.
- **History is replayed in steps.** The relay shares stored events (one allocation, not a copy per connection) and replays a `REQ`'s history in steps of at most 32 events, each step sent before the next is taken, so a client that stops reading holds one step and not the history. The whole replay has the idle limit (300 seconds) as its deadline and stops for shutdown. **Events evicted from the store while a replay is paused are skipped:** a replay sends the events still stored when it reaches them, then `EOSE`; with a narrow filter and 4,096 or more unrelated events published during a slow replay, matching history can be missed silently.
- **The subscription client** (the controller's side) bounds its writes (the `REQ`, a pong, the close) at 10 seconds and ends a relay that has been silent for 360 seconds (a live relay pings every 75 seconds at its default), so its owner reconnects; a full receiving channel no longer holds off shutdown.
- A live event that is published twice is still fanned out twice (unchanged).

**Network components (additions to the table above).**

| Component | Rule | Default | Configurable |
|---|---|---|---|
| Federation relay | handshake, idle, connections, subscriptions per connection, queue, one frame write | 10 s, 300 s (a ping every quarter), 256, 16 (`CLOSED` beyond), 256 events (the connection closes), 10 s (the connection closes; a `CLOSE` is given 1 s) | `RelayLimits` in the library API |
| Federation relay | a `REQ`'s history replay | steps of 32 events; the idle limit for the whole replay; stops for shutdown | `idle_timeout` |
| Federation subscription (client) | one write, silence from the relay | 10 s, 360 s (the owner reconnects) | no |
| Session stream (controller to runner) | one input or resize write, the closing end of stream | 10 s, 2 s | no |
| Session stream (runner relay) | one write in either direction | 10 s (the relay ends; tmux continues) | no |

**Host units and scripts.**

1. **Hub unit.** The shipped `stratum-hub.service` now lists `CAP_KILL` (the bounding set is `CAP_CHOWN CAP_SETUID CAP_SETGID CAP_KILL`). The hub stops a server by signalling its process group, and a group owned by another user (`user =` in a `[[server]]`) cannot be signalled without it. **Once the new unit is installed, the drop-in alpha.22 needed for this is not needed**; a leftover drop-in that adds `CAP_KILL` is harmless and can be removed. Run `systemd-analyze verify` on it, restart the hub and read an `initialize` answer, as for any unit change.
2. **Slot directories (`stratum-host.sh`): a layout that passed before can be refused now, by `add-slots` and by `check` (its item 7).** Nothing is changed for you; the script stops before it makes any image. It refuses:
   - a slot directory that is not owned by root, or whose mode has a group or other write bit (so a 0775 or 0777 slot directory; a named ACL entry that lets another user write raises the ACL mask, which `stat` shows as the group bits, so it is refused as group writable);
   - a slot directory with an ancestor owned by a non-root user who can write it, **even at 0755** (a slot directory under a user's home, or on a data mount owned by an administrator account);
   - a slot directory with an ancestor writable by group or others without the sticky bit (a 0775 `/srv` or `/mnt`, say). A sticky ancestor such as `/tmp` or `/var/tmp` is allowed by the check, but an image directory should not be kept in one by choice.

   **To fix a refusal:** `chown root:root` and `chmod go-w` the slot directory, `chmod go-w` (or `chmod +t`) the ancestor or move the slot directory under a root-owned path such as `/var/lib/stratum/slots`. The script never changes an existing directory. The default directory the script creates itself (root-owned, 0700) passes. `check` now reports item 7 as failed on such a node, so run it before `add-slots`.
3. **Slot images are made exclusively.** `add-slots` makes the image as a unique temporary file in the slot directory (root, 0600), hard-links it to `slot<N>.img` with `ln -T` (which fails if the name exists, a symbolic link included, and never follows one), checks that it is a regular empty root-owned file with one link, and re-checks its device and inode before every `fallocate` and `mkfs.ext4`. An image name that already exists, or a file swapped in during the run, stops the run with the image removed. The loop mount that follows uses the path (the slot directory check is the fence for it).
4. **Installer inputs are read once (`--rootless-extras` and `--slirp4netns`).** Both are copied once into a root-private staging directory made with `mktemp -d -p /tmp` (not under `TMPDIR`), the checksums are verified on the copies, and only the copies are used for the checks, the unpack and the copy into the tenant's `bin`. The unpacked archive also goes under `/tmp` now, so `/tmp` needs room for both inputs and the unpacked extras. **A symbolic link given as an input is now refused**, as is a path that is not a regular file; give the real file. The staging directory is removed on every exit.
5. **Dockerfile frontend:** see step 1. **The hub crate package** now carries `tests/fixtures/fake_mcp.sh`, which unit tests in `src/resident.rs` run, so the tests of the extracted package run.
6. **Documentation corrections** that need no action: the workspace egress proxy drops non-public DNS answers and refuses only when none remain (unlike the job egress service, which refuses the whole destination); the runner's route table lists its slot, egress and wipe routes; FT70's fixture is a reconstruction.

### What has not been run on a host (alpha.23)

**All four nodes were upgraded to alpha.23 on 13 December 2026, none was rolled back, and each kept schema 10 and an unbroken audit chain** ([record](../docs/evidence/step-4f/alpha23-host-run.md), [addendum](../docs/evidence/step-4f/alpha23-host-run.md#alpha23-addendum)). The checks of the changes were run on the multi-user node, and only some on the others. What was shown there: the upgrade of the seven images and the two projects with two long-lived workers untouched by it; a first start with no `session-ceiling` answering a fresh attach 503 `busy` with `Retry-After` through the real gate, the client waiting and then being accepted at 61.6 seconds, and the file written afterwards (mode 0600, 11 bytes); a captured request refused as used and then, after a controller restart, refused 503; an identical replay of a finished `release-workspace` returning the stored answer; the relay of the tag dropping a peer that sends pings and never reads 9 seconds after its writes stalled, where the old binary never did (and the four connections back within 2 seconds after the binary was replaced); the host script's `check` item 7 passing on the node's real layout, one slot made with a real loop device and `mkfs.ext4` on its third attempt with no temporary file left, and the 0770 slot directory and the planted symbolic link refused; a member's attach through the gate leaving an alpha.22 worker as it was (the same container id, `Created` and `StartedAt`, and no "workspace worker started" line in the runner's log), and ordinary typing and a three-minute idle through the relay with a real container; and the installed hub unit equal to the tag's. The pinned Dockerfile frontend built the images from the tag on three hosts (the frontend image's pull was observed on one). Two observations that predate alpha.23 are filed as [#89](https://github.com/DreamLab-AI/stratum/issues/89) and [#90](https://github.com/DreamLab-AI/stratum/issues/90). Both are fixed in alpha.24, not yet run on a host. #89: the delay is intended and stays (the pod proxy's restart window, see [Suspend, remove and purge a member](#suspend-remove-and-purge-a-member)); the message of `member suspend --wait` now says so. #90: the controller's federation subscriptions now wait for the signer to answer, for at most 60 seconds, logging "federation subscriptions wait for the signer to answer before they start" and then how the wait ended; and a wrap that cannot be unwrapped because the signer is unavailable is held and retried while the signer is down (logged once as "signer unavailable; holding inbound federation gift wrap until it answers"), not rejected. A wrap the signer keeps failing on while it answers other calls is dropped after three tries, logged as "the signer answers but not for this wrap; dropped inbound federation gift wrap", so one wrap holds the others back by well under a minute at worst. Before the fix a wrap rejected that way could come back, since nothing was stored for it and the relay replays the history it still holds on every reconnect, but only at the next reconnect, only if that came within six days (older wraps are refused unread) and only if the relay still held it (the relay keeps at most 4,096 events); otherwise it was lost, and a memory request in it would in any case be past its 60-second freshness by then.

The rest is checked by tests and by reading the code. Each new test of the controller and store fixes was shown to fail with its fix removed; the tests that pin existing behaviour (the strings alpha.22 sent, the slot route's cross-episode replay, the lapse of the fence) pass on the old code by design; for the runner, federation and host script tests that was not recorded run by run, and two internal reviews of them found tests that prove less than their names say, which were then strengthened. Specifically not run on a host:

- **The restart fence beyond the first start and one replay:** the 500 when the state volume is not writable, the fallback after a deleted or damaged file, a real stream (101) replay, a restored backup, and a real clock step (covered by a unit test only). The first-start fence, the replay and the gate passing `Retry-After` were run once, on the multi-user node, with a correctly clocked client; **no session request was made on the other three nodes**, so they were not run there.
- **Worker recreation on a real drift** (a tmpfs or `nofile` difference) and the `reused` field itself. Reuse itself was observed at an attach on the multi-user node by container identity (the same id, `Created` and `StartedAt`, and no start line in the runner's log), but `reused` is on the runner's socket only and is in no API answer, CLI output or log, so it was not read. The Podman compatibility API and a rootful host were not run.
- **The generation binding of operation ids** (an old id presented after the same key rejoined): a removed key cannot be invited again until its pod data is purged, so the check could not be made. Covered by the two `e3b_29` tests only; the identical-body replay of a finished release was run.
- **The runner's terminal relay and the controller's write bounds under stress:** a stalled pseudo-terminal, a split frame header and a revocation during a blocked write. Ordinary typing and a three-minute idle through the relay with a real container were seen. Inside the worker the attach runs `tmux attach`, and a tmux client always reads its terminal, so a program that ignores its input does not stall the exec's pseudo-terminal; the stall would have to be produced another way.
- **The staged installer inputs with a real tenant daemon install**, a real ACL case, the ancestor check against a layout it refuses, and the race against a live attacker. The script's tests use stubs and a temporary directory, and its ACL case runs only where `setfacl` and ACLs are available.
- **The federation relay's history replay in steps, the replay deadline, eviction during a paused replay, the subscription client's write bounds and the new relay's connection cap.** The relay's write bound against a peer that never reads was run, once, on loopback.
- **The enforcement rescan** against a store that fails and recovers on a real node (the test injects the failure; whether a background wake could also have found the work in that test was not ruled out).
- **The hub unit from the tag on a host other than the multi-user node**, and `stratum-host.sh check` item 7 against the other three nodes' slot layouts.
- **Not run in the local test runs** of the controller: the two `real_pod` tests, which need `STRATUM_TEST_POD_SERVER` (CI installs the pinned pod server).

Known limits that remain are listed in the release notes and in the [review record](../docs/reviews/2026-12-external-review.md) (issues #46, #47, #56 to #59, #70 to #74 and #76).

## Upgrading from `0.1.0-alpha.21`

`0.1.0-alpha.22` is a hardening release that follows an outside review of alpha.21. It changes no feature and adds no command. It makes single-use attach and stream requests, bounds what a workspace worker may use, binds wipe and release operation ids to the member, makes enforcement retry and prove stops, bounds the network components (egress proxy, sidecar relay, hub, memory service, federation relay), holds pod writes for a few seconds after a gate starts, and hardens the host units. Most of it is checked by tests and by reading the code, not on a host: see [What has not been run on a host](#what-has-not-been-run-on-a-host-alpha22) at the end of this section.

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in both releases), so rolling back to alpha.21 needs no restore (take `stratum backup` as you would before any upgrade). The one wire change is additive: `GET /v1/containers` on the runner gains an optional `workspaces` list, which an alpha.21 controller ignores.

**What you must do.**

1. Rebuild the images at the new tag (every image is tagged with the version; this covers the node, runner, gate and report images, and the harness image only if you build it: see step 2 and the harness note below). **Upgrade the runner (the tenant project) before the controller (in the node project)**, then the node project, in the order of [the alpha.18 upgrade](#upgrading-from-010-alpha18). The new controller's proof that a removed or suspended member's workers have stopped needs the runner's `workspaces` list. The reverse order also parses and is safe, but the old gap (a running workspace worker is not seen by the proof) stays open until both are new. `cargo install stratum-node-cli --version 0.1.0-alpha.22 --locked` for the client.
2. **Before upgrading a node whose workspace workers must survive**, compare each running worker's image and its memory, swap, pids and CPU limits with the new runner's spec (`docker inspect`). A running worker is recreated only at its member's next attach, and only if its image, its memory, swap, pids or CPU limits, or its mounts or identity differ from the new runner's spec; recreating it ends its tmux sessions once. A runner restart alone does not touch it. **Do not change `STRATUM_WORKSPACE_IMAGE` or the workspace sizing flags in the same upgrade.**
3. **Check that the workspace daemon applies cgroup limits** (delegation). The runner now reads the limits back after it starts a new worker, force-removes a worker whose limits were not applied and refuses with `workspace_unavailable` (field `limits`); the member is told to ask the operator. On a daemon without cgroup delegation every ensure that creates a worker therefore fails. A running worker that is reused is not checked.
4. **Install the new host binaries before the units.** Rebuild from the alpha.22 tag and install `stratum-egress-proxy`, `stratum-sidecar-relay` and `stratum-hub` in `/usr/local/bin` (and the telemetry binary where it is installed), built as in [the host README](host/README.md) and the sections that install them above. `egress install` copies only the unit. A new unit over an alpha.21 binary gives the new sandbox and none of the caps or idle defaults in the table below. **Correction (13 December 2026): this list missed `stratum-relay`**, the federation relay binary (built from `stratum-federation`; see step 4 of [the alpha.23 upgrade](#upgrading-from-010-alpha22)). Its source changed in alpha.22 too, and a node that did not replace it runs none of the alpha.22 relay limits.
5. Roll out the host changes in the order of "Host units and scripts" below.
6. Nothing else in your settings, manifests or consents needs changing.

**Sessions and workspaces (in the order a member meets them).**

- **Attach and stream signatures are single use.** The controller keeps each NIP-98 event id for two minutes (a bounded set of 8192 ids) and answers a repeat 401. Every CLI since alpha.2 signs with a fresh nonce, so no deployed CLI is affected; a third-party client that resends a signed `Authorization` header gets 401. The web client's behaviour is not verified from this repository.
- **A member holds at most four live tickets** (the oldest is evicted), and **a full ticket or replay table answers 429 `rate_limited`**, not 503 `runner_unavailable`. A script that matches the 503 needs the new status.
- **A client that does not read for 10 seconds is disconnected** (the tmux session continues), and a revocation is no longer held behind a stalled client.
- **A controller restart now stops the workers of removed members as well as suspended ones.** Every start enqueues one `stop_owner` and one list per removed member.
- **Enforcement retries back off** from 5 seconds, doubling to a ceiling of 60 seconds, while stops stay unproven, and reset once nothing is queued. A stop that succeeds while a workspace worker still runs is not recorded as a proof.
- **Wipe and release operation ids are bound to the member and the slot.** A member-scoped `wipe-workspace` or `release-workspace` that finished before the upgrade and is retried with the same `--operation-id` afterwards answers 409, not the stored answer. A release that finishes under the new binding is answered from the store when it is sent again.
- **Release and wipe answer 409 while a reservation of the slot is in flight.**
- **`stratumd --host-address` no longer reads the environment by itself.** The flags and `STRATUM_EGRESS_HOST_ADDRESSES` are unioned by the program, so a deployment that sets either or both behaves as before (no effect under the shipped Compose files).
- **Secret changes are pre-checked** (operation id, owner and installation state) before the signer is asked.

**Gate.** Two timing rules apply to pod writes (PUT and DELETE) and are not configurable; reads are unchanged.

- **A write dated more than five seconds ahead of the gate's clock is refused** (the gate logs the decision `clock_ahead`; the client sees 401 `unauthorized`). Check the clocks of the nodes and of any client machine before upgrading.
- **For about five seconds after a gate starts, a correctly clocked pod write gets 503 with `Retry-After`** (the client sees the envelope code `gate_unavailable`; the gate logs the decision `start_hold`). More exactly, a write dated at or before the gate's start plus five seconds is refused until 65 seconds after the start: 503 if it was signed after the start, 401 `unauthorized` (decision `before_start`) if it was signed before the start. A client whose clock is behind the gate's therefore gets 401 in the first seconds after a gate start, and is not retried. The alpha.22 CLI re-signs and retries the 503 (a command without its own busy retry makes at most five tries within about ten seconds; a command with the busy retry uses that path, three retries). **An alpha.21 CLI reports the 503 as an error only for a command without its own busy retry: run the command again.** A command that has the busy retry, such as `pod put`, retried the 503 at alpha.21 too (seen on a host at alpha.22). The browser front page does not retry (a retry would prompt the member's extension again). A write refused by the hold takes no rate token.
- A backwards clock step across a gate restart is outside what the hold covers.

**Network components.** All the caps below are per instance or per host, not per peer or per workspace: one workspace can hold a whole cap.

| Component | Rule | Default | Configurable |
|---|---|---|---|
| Egress proxy | idle tunnel | 900 s | no |
| Egress proxy | connections | 1024 per instance; over the cap, 503 | no |
| Sidecar relay | idle stream | 3600 s | `idle_timeout_secs` in the sidecar file |
| Sidecar relay | connections | 512 per host; over the cap, closed unanswered | no |
| Sidecar relay | concurrent network-namespace connects, Docker answer | 64; 10 s and 1 MiB | no |
| Hub | `per_connection` idle | 3600 s when unset | `idle_timeout_secs` per server |
| `stratum-ws-bridge stdio` | server closes the socket, or a write fails | exits 1 with one line on stderr (it was a dead pipe until the next call) | no |
| Federation relay | handshake, idle, connections, subscriptions per connection, queue | 10 s, 300 s (a ping every quarter), 256, 16 (`CLOSED` beyond), 256 events (the connection closes) | `RelayLimits` in the library API |
| Memory service | embedding call, request line, connections | 10 s connect and 30 s total with a 1 MiB answer cap; 8 MiB; 32 per surface | no |
| `stratum pod put` | body size | 50 MiB (it was 1 GiB) | no |

The idle defaults are new: a tunnel or stream quiet for longer than the default is now closed, so a long-lived idle session through the proxy or the relay is cut. Raise `idle_timeout_secs` where the relay or the hub needs more.

- **Federation:** rejected inbound messages are tallied per sender, one `federation.message_rejected` audit record a minute carrying a count (64 senders tracked, the rest together as `other`), where the audit held one record per rejected message. Wraps dated more than 10 minutes ahead are dropped unread. Only trusted peers that may send keep their relay subscribed. The tally bounds the rate of audit rows, not their total size.
- **Gateway token-limit field.** On a route with no `max_tokens_field`, the output limit stays in the request's own field (`max_completion_tokens` only when that was the one field sent, otherwise `max_tokens`) and the other field is removed. An explicit `max_tokens_field` on the route forces that field. Any present limit of zero is refused. A request carrying only `max_completion_tokens` relies on the upstream honouring that name; set `max_tokens_field` on the route if it does not.
- **IPv4-mapped IPv6 addresses are treated as their IPv4 address** in the host and LAN checks: a job tunnel whose DNS answer holds one is refused whole, the egress proxy drops such answers, and the gateway canonicalises an address before it checks it.
- A hand-written SHA-1 (the WebSocket accept key in `stratum-node-core`) is replaced by the RustCrypto `sha1` crate, which is that published crate's one new dependency. The official NIP-44 v2 test vectors were added for the signer and pass unmodified.

**Host units and scripts (rollout gates).** Roll these out one node first, in this order.

1. **Sidecar relay unit.** Keep the alpha.21 unit for rollback. Install the new `stratum-sidecar-relay.service` (capability bounding set `CAP_SYS_ADMIN`, `CAP_SYS_PTRACE`, `CAP_CHOWN`, `CAP_FOWNER`; `LimitNOFILE=8192`, `TasksMax=2048`, `MemoryMax=512M`, `LimitCORE=0`, and the Protect and Restrict lines). Run `systemd-analyze verify /etc/systemd/system/stratum-sidecar-relay.service`, restart, then read a byte through one `container =` target (a rootful and a tenant-daemon container if you use both) and through one TCP target. Watch `journalctl -u stratum-sidecar-relay` for `EPERM` on `open /proc/<pid>/ns/net` or `setns`: a wrong capability set fails at connect time, not at start.
2. **`/etc/stratum/sidecars.toml` must be readable by root without `CAP_DAC_OVERRIDE`**, which the bounding set no longer holds: owned by root, or readable by others. The same holds for the Docker socket (root-owned on a stock install). Otherwise the relay fails at start. **A socket that root's plain file permissions do not allow cannot be opened**, because the unit has no `CAP_DAC_OVERRIDE`: a rootless daemon's socket, owned by its user with mode 0660 or 0600, gets `Permission denied` (seen on a host at alpha.22, where a root-owned proxy of the tenant daemon's socket stood in for the test). A node that reaches a rootless daemon through a `container =` target needs a different arrangement until this is settled ([issue #76](https://github.com/DreamLab-AI/stratum/issues/76)).
3. **The egress proxy unit now runs as `stratum-egress`, not `nobody`, and is installed only through `stratum-instance <instance> egress install`.** The command creates the account (a system user with no home and a `nologin` shell; it keeps an existing one and refuses uid 0) and replaces the unit. An install that ran as `nobody` keeps doing so until you run `egress install` again, and `egress check` fails until then. **Re-run `egress install` after upgrading, then `egress check`**, which now also fails while the running process is not `stratum-egress`. A unit copied by hand without the account fails to start (status 217/USER) and workspace egress goes down on that node. **`egress install` refuses when the instance's `STRATUM_WORKSPACE_EGRESS_SOCKET` is not the template's path** (exit 2, nothing changed; seen on a host at alpha.22): a node whose proxy unit predates the template, with a hand-made unit and its own socket, keeps that unit and account until it moves to the template's socket. Do not rename or re-socket a running unit to satisfy the command ([issue #76](https://github.com/DreamLab-AI/stratum/issues/76)). Before installing, make each allow file named by `--allowlist-file` readable by `stratum-egress` (mode 0644 owned by root is fine): the proxy reads it itself and stops if it cannot.
4. **Telemetry without the `User=` drop-in stays root**, unchanged. The telemetry and hub units gain `LimitCORE=0` (telemetry also `RestrictSUIDSGID`, `LockPersonality`, `ProtectKernelModules` and `ProtectKernelLogs`) on the next unit install; nothing else changes.
5. **Host scripts.** Tenant-home files are now made, hashed and read as the tenant, not as root. `stratum-memory-provision.sh` exits non-zero when its REVOKE or GRANT fails, and reports a missing extension on stderr. The attach script says on stderr when `stratum-skills project` failed. `undo --with-bridges` compares mount sources by path as written and by `realpath -m` (issue #56 keeps the remaining text comparison). `refresh-lock.sh` refuses more stale version lines than before.
6. **Image builds** verify the `.crate` archives they install by checksum before unpacking (`deploy/Dockerfile` for `tools` and `client`, `Dockerfile.workspace.harnesses` for the bridge), and `Dockerfile.workspace.harnesses` now always downloads the cargo-auditable `.crate`. A build host needs network access to the registry for that.

**Workspace image.** The ws-bridge exit-code change (`stratum-ws-bridge stdio` exits 1 when the server closes) and the attach script's message on stderr when `stratum-skills project` failed ship in the workspace image (`Dockerfile.workspace.harnesses`). They take effect only when you rebuild that image and move the node to the new image id, which recreates every worker at its member's next attach. An upgrade that leaves the image unchanged, as step 2 advises, does not get them.

### What has not been run on a host (alpha.22)

Four nodes were upgraded to alpha.22 in place and checked on 12 December 2026, and two further passes ran more of the checks on 13 December ([record](../docs/evidence/step-4f/alpha22-host-run.md), [second pass](../docs/evidence/step-4f/alpha22-host-run.md#alpha22-pass2), [third pass](../docs/evidence/step-4f/alpha22-host-run.md#alpha22-pass3)). Those runs showed on a host: a replayed attach request and a replayed stream request each refused as already used, a replayed attach costing no ticket, and a fifth ticket evicting the member's oldest; the operation id of a finished `release-workspace` refused with 409 for another member; a new worker's cgroup limits read back as applied; the gate start hold (503 with `Retry-After`, retried by the alpha.22 client) and the refusal of a write dated ahead of the gate; a non-administrator key refused on `release-workspace`; the relay's hardened unit reading through a TCP and a `container =` target with no `EPERM`; the hardened telemetry unit with no permission error and the same output as before; the slim harness image build passing and failing where it should; and the egress proxy, hub and telemetry binaries replaced and restarted on two hosts. **One check failed on an installed unit: the egress proxy's cap of 1024 connections answers 503 only when the unit allows more descriptors than that.** A hand-made unit with the default soft limit of 1024 ran out of descriptors first and answered nothing (the proxy kept running and recovered); a transient unit with the template's `LimitNOFILE=4096` answered 503 to exactly the excess. **Set `LimitNOFILE=4096` in any egress proxy unit you made by hand** (a tunnel holds two descriptors, so a limit at or below about 2100 can fail before the cap is reached). On one host a drop-in with that limit, a reload and a restart took the proxy from no answer to 503 on exactly the excess; on another it was applied with the restart cutting no tunnel, and the burst was not run there. The third pass ran, on throwaway instances of the shipped binaries and unit files: the egress proxy's idle limit (a tunnel that sent nothing was closed at 900 seconds, one that kept sending was not; the limit has no setting, and the proxy reaches public addresses only); the relay's cap of 512 connections (the others dropped with no data, and the unit's descriptor and task limits were far from reached) and its idle limit; the hub's `per_connection` cap and idle limit (the resident listener's `max_http_connections` queues over-cap connections and does not refuse them); the hardened hub unit; and a real `egress install` and `egress check` for an invented instance (the `stratum-egress` account made, the template unit running as it, 503 on exactly the excess over the cap, then removed except the account). The hardened hub unit also replaced the older one on the multi-user node, with the same `initialize` answer before and after and a clean journal. **A fault in the hardened hub unit: its capability set lacks `CAP_KILL`**, so for a server that runs as another user (`user =`) the hub cannot signal the server's process group: a background process the server leaves behind, and a server that does not end when its input closes, both live until the hub stops, and the `per_connection` cap then no longer bounds the live processes. Fixed on main after the tag: the shipped unit now lists `CAP_KILL`, and the fixed unit replaced the older one on the multi-user node and, on a throwaway hub on another host, reaped a hung server and swept a leftover process. Installs of alpha.22 still need the fix (the alpha.23 unit carries it): add `CAP_KILL` to `CapabilityBoundingSet` yourself in a drop-in if any of your servers run as another user (the multi-user node's one resident server is affected only if it ever hangs). Not run on a host: the operation id bound to a member in `wipe-workspace` with an identical request (a 409 was got, but the differing body explains it; unit tests cover the identical case); the `limits` refusal when the daemon applies no cgroup limits (unit tests cover it); the 429 for a full ticket table (a unit test fills the replay set, and one added on main after the tag, `a_full_ticket_table_refuses_a_new_member_with_429`, fills the table of 256 tickets; neither was run on a host); the relay's `container =` path under load; the installed units on the other nodes; workspace egress through a replaced or installed proxy; the slim image in a workspace (tabs and `agy mcp list`); the host services on one node; and a rootful host. Known limits that remain are listed in the release notes (issues #46, #47, #56 to #59 and #70 to #74 and #76).

## Upgrading from `0.1.0-alpha.20`

`0.1.0-alpha.21` adds one administrator command (`stratum member release-workspace`), makes the egress service refuse the node host's own addresses, adds host-script commands for per-slot directories, member directories, host addresses and the workspace egress proxy unit, moves `agy`'s MCP servers to the file `agy` reads, builds the harness image with a load check, and points OpenCode at the model gateway in the default profile. Most of it is untested on a host: see [What has not been run on a host](#what-has-not-been-run-on-a-host-alpha21) at the end of this section.

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is 10 in both releases; `schema.rs` and the migrations are untouched). The store gains one audit event, `workspace.released`, and two error values, with no table or column change, so rolling back to alpha.20 needs no restore (take `stratum backup` as you would before any upgrade). A rolled-back node has no `release-workspace` route, and its audit trail keeps the `workspace.released` records written before the rollback.

**What you must do.**

1. Rebuild the images at the new tag (every image is tagged with the version, and the harness image build changed), then upgrade the runner first and the node project second, in the order of [the alpha.18 upgrade](#upgrading-from-010-alpha18). `cargo install stratum-node-cli --version 0.1.0-alpha.21 --locked` for the client: `release-workspace` needs an alpha.21 client **and** an alpha.21 node.
2. If you use LAN egress (`egress.lan_cidrs`), **check the ranges against the host's addresses first** (below). **After the upgrade, a node whose `egress.lan_cidrs` already covers a host address keeps its stored configuration** (it is not re-checked at start) **and the egress service refuses that address, but the next configuration apply is refused until the range is narrowed:** the check reads the whole resulting configuration, so it also stops an apply that does not touch `lan_cidrs`.
3. Set `STRATUM_EGRESS_HOST_ADDRESSES` for the egress service, whether you use LAN egress or not (below). If you start the node project with `stratum-instance`, this is done for you unless your instance file has its own line.
4. Nothing else in your settings, manifests or consents needs changing. A node that sets none of the three per-slot directory roots (below) and does not use the workspace egress proxy keeps working as it did.

**New: release a departed member's workspace.** `stratum member release-workspace <did> [--reason <text>] [--yes]` frees the workspace slot of a removed or cancelled member now, without waiting for `purge_not_before`. It is for the administrator only (a steward is refused with 403), and it refuses a member who has not left (suspend and remove them first; the client reads the member before it asks). It moves the member's `reserved` or `assigned` slot to `wipe_pending`, writes one `workspace.released` audit record (the reason, 1 to 200 characters with no control or invisible formatting character, is in it), and then runs the same wipe as `member wipe-workspace` in the same request. Without `--yes` it asks first, because the workspace files are deleted and are in no backup. The member's pod data, their record and their purge date are not touched: the pod data stays until `stratumd purge`, and the member cannot be admitted again until then (re-admission is refused while pod data is present, and while the slot has not finished wiping). A later purge moves no slot. A `quarantined` slot is left alone (use `workspace reinstate` or `wipe-workspace --slot <slot> --quarantined`).

If the workspace is in use (a container of the member, or one mounting the slot, exists in any state) the wipe is refused (409 `workspace_in_use`, exit 48), nothing is deleted, **and the slot stays in `wipe_pending`, waiting for its wipe**. Run the same command again once the container is gone (the node removes finished containers within about 30 seconds), or run `member wipe-workspace <did>`; sending a finished request again with its `--operation-id` returns the stored answer.

**A finding about the purge date.** The purge date is fixed when a member is removed: it is worked out once, from the grace in force at that moment, and nothing changes it afterwards. Setting the grace to 0 later does not shorten an existing one, so there was no way to free a removed member's slot early by configuration; `release-workspace` is that way ([record](../docs/evidence/step-4f/alpha20-host-run-2.md)).

**Egress: the host's own addresses are refused.** The egress service (the one that makes external and LAN connections for jobs; not the workspace proxy below) now refuses to connect to any address the node host itself holds, in both classes. A LAN tunnel that resolves to one is recorded as `lan_host_address`; an external tunnel as `host_address`. The job itself is told `address_class` for both. The specific reasons are recorded in the usage rows and the audit trail, so a script that matches reasons needs the new names.

- **The list is `STRATUM_EGRESS_HOST_ADDRESSES`** (comma-separated CIDRs, IPv4 as `/32` and IPv6 as `/128`, for example `192.0.2.7/32,2001:db8::7/128`), or `--host-address` on the service, repeated. A malformed entry stops the service starting. `deploy/compose.egress.yml` passes the variable to both the node and the egress service; the variable is not in `compose.yml`, so a node started without that override has no list.
- **With `egress.lan_cidrs` set and no host address given, every LAN tunnel is refused as `host_addresses_unset`**, and the service logs that once at start. External tunnels are not affected by an empty list, **but nor are they checked against the host's addresses**: the external-class check only works when the list is not empty. That is why every operator should set it, not only those who use LAN egress.
- **How it gets set.** `stratum-instance <instance> node up|create|start|restart|run` computes it at start from `ip -o addr show` (every `scope global` address, Docker bridge addresses included; loopback and link-local addresses are refused by address class already) and passes it to the project, unless the instance file has a `STRATUM_EGRESS_HOST_ADDRESSES` line. A line that is present, **even if empty**, is taken as given (and `stratum-instance` refuses a value `parse_host_addresses` would refuse: canonical CIDRs only, with no address bit set below the prefix, so `192.0.2.7/24` is refused and `192.0.2.7/32` passes): an empty line means an empty list, with the consequences above. `stratum-host.sh host-addresses` prints the same list (read-only) for an instance file or an env file. If `ip` fails or lists no global address, `stratum-instance` stops with "Nothing was started" and tells you to set the variable in the instance file. An address the host gains later is not covered until the next start.
- **Every node start through `stratum-instance` now reads the host.** It runs `ip -o addr show` for each `node up`, `create`, `start`, `restart` and `run`, **with or without the egress overlay**, unless the instance file has the line. If `ip` is missing, fails or lists no global-scope address, the node is **not started** (the error says so and names the line to set). The way out is a `STRATUM_EGRESS_HOST_ADDRESSES=` line in the instance file, which may be empty: an empty line starts the node, and then every LAN tunnel is refused as `host_addresses_unset` if `egress.lan_cidrs` is set, and the external-class host check does nothing. Without the egress overlay (`compose.egress.yml`) the controller is given no host addresses and makes no overlap check, as before.
- **"Host address" includes the gateways of Docker bridges**, so a range that covers the default bridge network, such as `172.16.0.0/12` over `172.17.0.1`, is refused at the next `config apply` and at a first bootstrap claim (nothing is written and the claim can be sent again after it is narrowed). This is checked **even when `egress.lan_enabled` is false**, because the check reads `egress.lan_cidrs` whatever the switch says. To narrow a range, apply a smaller list, for example `stratum config apply --set egress.lan_cidrs=192.0.2.0/25,192.0.2.128/26` (lists are comma-separated; at most 16 entries, so leaving out one host from a /24 takes up to eight), or an empty list with `--set egress.lan_cidrs=`; preview first with `stratum config preview`, which does not run this check.
- **A range that covers a host address is refused at configuration time.** `config apply` and the first claim answer 422 with "entry N holds an address of the node's host" (the address is not echoed) for an `egress.lan_cidrs` entry that contains an address on the list. The check reads the whole resulting configuration, not only the change, and the stored configuration is not re-checked at start: **a node whose stored `lan_cidrs` already covers a host address has every later apply refused until the entry is narrowed**, even for an unrelated change. The service itself refuses the dial either way. Compare your ranges with `stratum-host.sh host-addresses` before you upgrade. `config preview` does not run this check yet, so a preview can pass and the apply then fail.
- **Not yet run on a host:** the refusals themselves (SJ175a in the [contract](../docs/expectations/step-4f.md)). At alpha.20 a range holding the host's own address was accepted and dialled (SJ171, inconclusive on reach).

**Per-slot directories and the host scripts.** All of these are in `deploy/host/stratum-host.sh` and `stratum-instance`; [`deploy/host/README.md`](host/README.md) has the arguments. They were tested against stubbed commands, not on a host.

- **`add-slots` makes the per-slot directories.** Given `--auth-root`, `--cache-root` and `--member-skills-root` (in an instance file `STRATUM_WORKSPACE_AUTH_ROOT`, `STRATUM_WORKSPACE_CACHE_ROOT` and `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT`, the same settings that give the runner `--workspace-auth-root`, `--workspace-cache-root` and `--workspace-member-skills-root`), it makes `<root>/<slot>` for each slot (mode 0700, owned by the tenant-mapped 65532) and records them; `check` reports one line per slot per root. **An existing node needs to do nothing:** with a setting empty or unset the runner takes no root for it, and `stratum-instance` passes no option for it, so an alpha.20 node without them runs unchanged. A node that has them set already needed the directories made by hand, as the alpha.19 notes said; `add-slots` now makes the ones that are missing.
- **A missing per-slot directory is now named.** A worker create or a reserve's check container that cannot start because `<root>/<slot>` is missing answers 409 `mount_source_missing` with the `field` `workspace_auth_root`, `workspace_cache_root` or `workspace_member_skills_root`, and the member is told which kind and to ask the operator, with no host path. (A wipe's container still answers `daemon_error` for it.) A missing memory directory names `stratum-host.sh member-dirs`.
- **`remove-slots --slot <slot>`** (repeatable) takes the named slots out of a project, and their per-slot directories with `rmdir`, only once the slot is gone and the directory is empty. Contents are never deleted. It touches no bridge. Use `--dry-run` first.
- **`undo --project <name>` keeps the bridge directories** (the lease and runner bridges and the project directory) and prints `kept (in service)` for each, unless you pass `--with-bridges`. With it, any bridge mounted by a container on the node, tenant or rootful daemon is refused, as is an ancestor of one, and every bridge is refused if a daemon cannot be listed. `undo --dry-run` ends with a "would remove directories" line and exits as the real run would.
- **`member-dirs`** makes `<memory dir>/<member hex>` for each `--member` (also `check --memory-dir <dir> --member <hex>`), the one command a new member needs before their first attach when memory is on. `--memory-dir` must be root-owned and not group- or world-writable.
- **`stratum-instance <instance> egress install|check [--dry-run]`** installs `deploy/host/stratum-egress-proxy@.service` and enables `stratum-egress-proxy@<instance>`, the allowlisting proxy that workspaces with no network reach over a Unix socket (`/var/lib/stratum-egress-<instance>/egress.sock`). `install` needs root and refuses to replace a unit it did not write. `check` fails unless `STRATUM_WORKSPACE_EGRESS_SOCKET` in the instance file is that path, so a node that keeps its proxy socket elsewhere must change one or the other before it uses the unit. **The unit runs as its own system user, `stratum-egress`,** which `egress install` creates when it is missing (not `nobody`, a shared account, and not a dynamic user, whose state directory would be unreachable to the tenant daemon); a node that installed the alpha.21 unit runs `egress install` again to move over (the unit is replaced and restarted). The proxy is a separate program from the egress service above and does not check host addresses. A node that does not run the proxy is not affected.

**Harnesses.**

- **`agy`'s MCP servers move.** `agy` reads `~/.gemini/config/mcp_config.json` and ignores `mcpServers` in `~/.gemini/settings.json`, which is where the projector wrote them up to alpha.20 (so `agy` listed none). The projector now writes the first file, in the shape `agy mcp add` writes (captured from `agy` 1.5.20). The servers it wrote to `settings.json` are removed at the next attach (an alpha.20 ledger is read as it was), a member's own entries there are kept, and the `ui.*` settings stay. The attach script runs with `umask 077`, so `.gemini/config` is 0700 and the file 0600. A member's own `agy mcp disable` is expected to be reverted at the next attach (not run on a host).
- **The harness image build checks what it copies.** `deploy/workspace-bundle.sh` now copies each harness's whole runtime closure (by `nix-store -qR` where that exists, else every store path the staged glibc names), and the last build step runs `deploy/workspace/check-binaries-load.sh`, which fails the build if any bundled binary cannot load (run with `--version`) or a Nix glibc has no `libgcc_s.so.1` in its loader's system search path. `stratum-ws-bridge` is built in the image from the staged source, as `deploy/Dockerfile` builds it, unless you give a prebuilt one. **`stratum-sessions` was still a prebuilt binary you supplied** at that release (it was not in the deployment lock yet); without it the attach script seeds the tabs itself. A later change builds it in the image too, as described in the slim harness image section. `systemscape` is started only if `systemscape --version` succeeds. See [the slim harness image](#the-slim-harness-image-dockerfileworkspaceharnesses) for the steps and the release check.

**Default profile: OpenCode, and only OpenCode, is pointed at the model gateway.** When the gateway socket (`/run/gateway/gateway.sock`) is mounted, the shipped profile writes a provider `stratum-gateway` (base URL `http://127.0.0.1:8119/v1`, a placeholder key the gateway ignores) and `model = "stratum-gateway/default"` into OpenCode's configuration, at each workspace's next attach after the upgrade. `claude`, `codex` and `agy` keep their own provider logins. Without the socket the feature is left out. A member's own `model` in OpenCode's configuration is kept. There is no switch to turn this off. **The gateway must offer a model named `default` on a route of the OpenAI API style,** granted to each member who should use it (one `default` per API style for the whole node), with `max_output_tokens` of at least 32000 (OpenCode's own request). A member without the grant gets 404 from OpenCode until they set their own model. See [`deploy/workhorse/profile.toml`](workhorse/profile.toml) and the [gateway page](../docs/crates/stratum-gateway.md).

### What has not been run on a host (alpha.21)

Everything above was checked by tests and by reading the code, not on a host. Not run: the harness image build with the load check, and its broken-bundle release step; `agy mcp list` in a workspace showing the projected servers (including the registry's SSE entry, which `agy` may not speak), and a member's `agy mcp disable` being reverted; the System, Activity and Federation tabs opening in the new image; `release-workspace` on a real node (E3b.38a); the refusals of the host's own addresses (SJ175a); `stratum-instance` computing the list on a real host; the egress proxy unit and `egress install|check`; OpenCode through the gateway from the projected configuration (G43; at alpha.20 the host run used a hand-written configuration); and the new host-script commands and `undo --with-bridges` against real daemons. A rootful host has not been run.

## Upgrading from `0.1.0-alpha.19`

`0.1.0-alpha.20` changes no feature. It holds the image mount-point mode fix, stop-signal handling in every daemon, two corrected egress audit answers, and documentation (host records, the restore steps).

**The store schema does not change.** It stays at schema 10 (`DB_SCHEMA_VERSION` is the same in both releases and no migration is added), so no backup is needed for the upgrade itself (take `stratum backup` as you would before any upgrade), and rolling back to alpha.19 needs no restore. No wire contract changes in this release, but upgrade the client with the node as always.

**What you must do.** Rebuild the images at the new tag: the `Dockerfile` changed (the mount points are made with `--chmod=0700`) and every image is tagged with the version. Upgrade the runner first, then the node project from the new `compose.yml`, in the order of [the alpha.18 upgrade](#upgrading-from-010-alpha18). `cargo install stratum-node-cli --locked --version 0.1.0-alpha.20` for the client. Nothing in your settings, manifests or consents needs changing.

**Mount points.** Images built at alpha.20 carry their mount points at mode `0700`, as this guide has always said; the alpha.19 images carried `0755`. A volume that already holds files keeps its mode, so an existing node keeps `0755` on its volumes until you run `chmod 0700` on each volume's root as 65532, or recreate the volume (see [Volumes](#volumes)). The risk is low and nothing stops working if you leave it. That a node starts and binds its sockets on `0700` volumes made by the fixed images has not been run on a host.

**Stopping.** Every daemon now installs its stop-signal handlers before it reports ready, and the signer, memory server, egress proxy, egress jobs service, relay and sidecar relay stop cleanly on `SIGTERM` (the signer removes its sockets). The tests check the signals; a stop of an alpha.20 daemon on a real host was not run (the upgrade stopped alpha.19 daemons, and one `egress-jobs` daemon ignored `SIGTERM` for the ten-second grace period). Nothing needs doing.

**Run on four nodes.** The upgrade from alpha.19 was run in place on four nodes, with the schema unchanged, the audit chain continuous, `public_config_hash` unchanged and the mount points of the running node containers at `0700` where no volume sits behind them. Existing volumes were left at `0755`, and a node started on volumes made at `0700` by the fixed images has not been run ([record](../docs/evidence/step-4f/alpha20-host-run.md)).

**Two egress answers changed (a behaviour change for anything that reads them).** Which connections are refused is unchanged and no reason name is new, but two refusals are now recorded under their real cause:

- A tunnel that was narrowed out of the view and then listed again now answers `not_listed`, not `address_class`. Only a LAN tunnel can end as `address_class`.
- A tunnel killed during the last failed dial now answers 403 `not_listed`, not 502 `connect`.

Usage rows and audit records follow the same causes. A script that matched the old reason for either case needs the new one.

## Upgrading from `0.1.0-alpha.18`

`0.1.0-alpha.19` holds four changes: IANA time zones for calendar schedules (Step 4f, slice 4a), the LAN egress class with re-consent, the server-name check and the actuation class (slice 4b), and two fixes found on a host at alpha.18 (the `egress-run` volume, below, and the runner's refusal of overlapping paths). **One rootless host has run the upgrade, the egress cases and the server-name check** ([record](../docs/evidence/step-4f/alpha19-host-run.md)): the alpha.18 to alpha.19 upgrade in place (schema 9 to 10, a backup first, the `egress-run` volume below, the runner's paths, an existing consent kept, an alpha.18 client refused with exit 67), SJ115 to SJ118, SJ172, the network half of SJ173, and a clean install of the egress parts from this guide. **Not run:** the LAN class (SJ170, SJ171, SJ174), the hostile-view half of SJ173, and the host case of time zones (SJ211; two installations are armed for real clock changes in March and April 2027). A rootful host was not run. Treat the first upgrade of a real node as another run of it.

**Back up first, and do not plan to go back.** The store moves from schema 9 to **schema 10**, one way. The controller migrates `stratum.db` at its first start, in one transaction. A `0.1.0-alpha.18` controller refuses a schema 10 file (it reports an unsupported schema and changes nothing), so take `stratum backup` before you start. **Rollback** means restoring that backup with the alpha.18 images. Schema 10 adds four columns to the two egress tables of schema 9 and changes no table otherwise; every existing row reads as the LAN class off, actuation off and no LAN destinations.

**Upgrade order.** The runner first (it is the one component whose start can now be refused by its own arguments: see below), then the node project from the new `compose.yml`, and the egress service **before** you switch the LAN class on. With the class off, the view the controller sends the egress service is the slice 3 view, so an alpha.18 service keeps working under an alpha.19 controller until you set `egress.lan_enabled`. Upgrade clients with the node: a client older than the node cannot consent to the version 2 terms (exit 67).

### If you ran the egress overlays at alpha.18: the `egress-run` volume

At alpha.18 the `node` and `egress-jobs` images had no `/run/egress`, so Docker made the `egress-run` volume root-owned and the controller could not bind its socket there (`controller socket could not be bound: Permission denied`). The alpha.19 images carry `/run/egress`, owned by 65532 (`deploy/Dockerfile`, both the `node` and the `egress-jobs` stages), and a test checks that every named volume of every service has such a directory, owned by that user and made with mode 0700 in the image build. **Docker copies the image's ownership into a volume when the volume is new and empty.** **Measured on one rootless host** ([record](../docs/evidence/step-4f/alpha19-host-run.md)): an `egress-run` volume that alpha.18 had made root-owned and empty, on which the alpha.18 node restarted in a loop, was **not removed**; the alpha.19 node came up on it with no restart, and Docker had changed the volume's owner to 65532 at the first use (its mode stayed 0755, see the note below). **Not measured:** a volume that is not empty, and a rootful host. So, for any case other than the measured one, and for any node that does not come ready after the upgrade, remove the volume once: it holds only the controller's `egress.sock`, which is made again at start. A node that never used the overlays has no such volume and needs nothing.

**Mode.** The alpha.19 images carry their mount points at mode `0755`, not `0700` (a `COPY` creates the destination with the default mode; the `Dockerfile` adds `--chmod=0700` from `0.1.0-alpha.20`; a build of the `node` and `egress-jobs` targets from it showed mode 0700 on their mount points and on a new volume ([record](../docs/evidence/step-4f/alpha19-host-run.md#findings)); four nodes have since been upgraded to the fixed images, on their existing volumes ([record](../docs/evidence/step-4f/alpha20-host-run.md)), but no node has been started on a volume the fixed image made; see [Upgrading from `0.1.0-alpha.19`](#upgrading-from-010-alpha19)). A volume that already holds files keeps its mode; for an empty existing one, Docker changed the owner at first use but its mode was not measured with the fixed images. So a node installed or upgraded before the fix keeps 0755 on its volumes until you change it (`chmod 0700` on the volume's root from a container as 65532) or recreate the volume. The risk is low (each container has one user, and the volumes sit under the daemon's data root), but the documentation said 0700 and the mount points of `keys`, `state`, `pods`, `control` and the socket directories were not. The signer sets the `secrets` directory to 0700 itself at every start, so that one was not affected.

```
docker compose -p <project> -f deploy/compose.yml -f deploy/compose.egress.yml down
docker volume rm <project>_egress-run
docker compose -p <project> -f deploy/compose.yml -f deploy/compose.egress.yml up -d
```

Use the same `-f` and `--env-file` arguments as you start the project with, and do not add `-v` to the `down`: it would remove every other volume. If you worked round the fault by changing the volume's owner by hand, the volume is already usable and removing it is harmless.

### The runner refuses overlapping paths

`stratum-runner serve` now refuses to start if a `--workspace-*` host path equals, contains or lies inside `--lease-bridge`, `--egress-bridge` or the runner bridge beside `--lease-bridge`, and names the flags. The `--workspace-egress-socket` flag is also compared by its parent directory. Paths are compared as written, with `.`, `..` and repeated `/` resolved; symlinks and bind mounts are not followed, so another route to the same directory is not detected. The check applies to a runner with workspace slots whether or not it uses the egress overlays, so **look at your runner's `--workspace-*` values before you upgrade it**; a runner without workspace flags is unaffected. The README step for the egress bridge also now names both mapped 65532 users in its `setfacl` line; if your bridge was prepared from the alpha.18 text, see [A job cannot reach its egress socket](#a-job-cannot-reach-its-egress-socket).

### An external tunnel must open with a TLS hello (a behaviour change)

At alpha.18 an approved application could send anything through an external tunnel. From alpha.19 the first bytes a job sends through an external tunnel must be a TLS `ClientHello` whose server name is the destination's host. The service still answers `200 Connection Established` first and then, if the first bytes are plaintext, a hello with no server name, a different name, or something malformed, **closes the connection** and records `server_name` in the audit log. An application that speaks TLS to its destination is unaffected. A client that sends Encrypted Client Hello shows only its outer name and is refused unless that is the destination. LAN tunnels are not checked. If an application you approved sends plaintext through an external tunnel, it stops working at this upgrade. On one rootless host at alpha.19 an external tunnel that opened with plaintext, on port 443 and on port 80 of a listed host, got the 200 and was then closed, with the reason `server_name` in the usage rows and the audit trail, and a TLS client to the listed name still worked ([record](../docs/evidence/step-4f/alpha19-host-run.md)).

### Consent terms version 2

The consent terms are version 2 (they cover the LAN class and an application's declaration that it acts, and the words shown changed). **An installation consented at alpha.18 keeps exactly what it consented to and is not asked again by the upgrade**: what a lease may reach is the intersection of what the node offers now and what the member consented to, by destination, and does not compare the stored version 1 hash. A member consents again only when the node offers more than the consent covers (a destination of either class, or the actuation declaration, that the consent does not hold: the administrator approves more, or a class is switched on), and nothing is widened until they do. An installation that is still waiting for its first consent, and any re-consent, is shown the version 2 terms, which an alpha.18 client cannot consent to (exit 67).

### What needs no action

- **The LAN class is off by default** (`egress.lan_enabled`, `egress.lan_cidrs`, per application `--lan on`). Leave it off unless you have read [the LAN section above](#the-lan-class-re-consent-and-the-actuation-class-step-4f-slice-4b): its firewall rules are written for rootful Docker with the iptables backend only, have not been run, and `egress.lan_cidrs` must not cover any address the host holds.
- **The actuation class is off by default** (`egress.actuation_enabled`, per application `--actuation on`).
- **Time zones are optional.** A schedule is read in UTC unless `--tz <zone>` names one. The zone database is bundled in the node (`jiff` with its bundled database, never the host's zoneinfo), and the zone is stored in a column that has existed since schema 7. Rolling back is the restore above; a zone set after the upgrade is lost with it.

## Upgrading from `0.1.0-alpha.17`

`0.1.0-alpha.18` holds four changes, all **released**: signer-held secrets released per lease (Step 4f, slice 2), approved egress for jobs (slice 3), single-instance locks for the gateway and the hub with a clear refusal for a missing member directory, and the removal of `context7` from the shipped registry. Their host cases were run once, on one rootless-Docker host with the `0.1.0-alpha.18` release ([record](../docs/evidence/step-4f/alpha18-host-run.md)): SJ70, SJ71, SJ116, SJ117, G40 and G41 passed; SJ72 passed as a scratch-project restore of a real backup (the live node was not restored in place and no job ran after the restore); SJ118 passed with a local throwaway resolver (DNS rebinding only; no firewall rule was tested); and SJ115 **passed in part**. SJ115 failed as the host step was first written (the jobs' user had no ACL entry, and a real job got `Permission denied (os error 13)`) and passed once the entry was added on a strict default ACL (`g::---,o::---`, both mapped-65532 entries, `m::rwx`). What ran there is the ownership and modes of the bridge root, a lease directory and the socket, and real jobs with and without the jobs' entry; what did **not** run is a check that the egress service itself cannot write the bridge root (a stand-in container as its user could not), the documented one-line command as written, and a rootful host. The volume fix in the section above has **not** been run on a host. Treat the first upgrade of a real node as the run of the rest.

**Back up first, and do not plan to go back.** The store moves from schema 7 to **schema 9**, one way. The controller migrates `stratum.db` at its first start, in one transaction, with one `store.migrated` record naming where it started; a file at schema 6 or 8 is taken to 9 in the same way. An alpha.17 controller refuses a schema 9 store, so take `stratum backup` before you start. **Rollback** means restoring that backup with the alpha.17 images (the `secrets` volume can stay; the older signer ignores it). Schema 8 adds `installation_secret` and `secret_release`; schema 9 adds `application_egress`, `installation_egress`, `egress_usage` and `egress_day`. No existing table changes.

**Upgrade order.** The runner first (an older runner refuses a create that carries `egress`), then the signer, **started from the new `compose.yml` with the new images**, then the proxy, the gate, the egress service if you use it, and the controller last. A new controller with an old signer cannot list or set secrets (the member sees `signer_unavailable`); a new signer with an old controller works as before.

### Secrets (slice 2)

Contract: [step-4f.md](../docs/expectations/step-4f.md#step-4f-slice-2-secrets-held-by-the-signer-released-per-lease). Guide: [scheduled jobs](../docs/guides/scheduled-jobs.md#secrets). A member sets secrets for an installation; a job is given each once per lease.

- **A new volume, `secrets`, mounted by the signer alone.** `deploy/compose.yml` declares it and gives the signer `--secrets /secrets`. The signer makes its own post-quantum `age` identity there at its first start and keeps one record per secret. **Bring the new `compose.yml` with the new images**: the signer image carries an empty `/secrets` directory, so a signer started from an old compose file would write the identity into the container's own layer and lose every secret when the container is recreated. Nothing checks this for you. Outside Compose, pass `--secrets <dir>` (a directory only the signer's user can enter); the default is `/secrets`.
- **Host steps: none beyond the volume.** The ownership of the volume comes from the image, as for `keys`. On one rootless host the volume was created at the first start of the alpha.18 signer on a node that had none, mode 0700, owned by the signer's user, and mounted by the signer alone (SJ70; [record](../docs/evidence/step-4f/alpha18-host-run.md)).
- **The signer checks the `secrets` volume's ownership and mode at every start.** It sets the directory to `0700` and reads it back, and **stops** if another user owns it or the mode cannot be set. The signer also holds the node key, so a mis-owned `secrets` volume stops all signing, not only secrets: the image creates `/vol/secrets` for the signer's user (UID 65532) and the `compose.yml` mounts it; a volume made by hand must be owned by that user.
- **Start the signer with the right `--keys`.** At start the signer removes the records of application keys it does not hold. A signer pointed at an empty or wrong keys directory makes a fresh keystore, holds no keys, and removes every record: the members set their secrets again, but nothing warns first. Compose passes `--keys /keys` and `--secrets /secrets` together; keep them together.
- **Backups carry no secret values, on purpose.** Neither the keystore export nor the controller's backup holds the `secrets` volume. After a restore onto a node whose signer holds no secrets, the controller finds each secret of a live installation (state `pending_consent` or `active`) that it recorded as `set` but the signer does not hold, marks it `missing` and writes `secret.lost`; the member sets each again (`stratum app secret list <installation>` shows them, and exits 66 while a required one has no value), and a job that requires one fails with the outcome `secret_missing` until then. If the `secrets` volume survives and the restored keys keep their public keys (an in-place restore), the secrets are still there and live. On one rootless host that held in a scratch-project restore of a real backup (the row stayed `set` for 150 seconds and no `secret.lost` was written); the live node was not restored in place and no job ran after the restore (SJ72; [record](../docs/evidence/step-4f/alpha18-host-run.md)). Back up the `secrets` volume only if you accept that anyone who can read the volume and the records can read every secret. **The node's operator can read every secret**; the client says so before it sends a value.
- **Members need the node's DID to set a secret.** `stratum app secret set` requires `--node <DID>` (or `STRATUM_NODE`), the DID the administrator gave a member to join with. `list` and `delete` do not take it. Tell members: a client that read the DID from the node it is talking to would trust whoever answers for the node.
- **Client exit codes.** 65 (the node refused a secret: undeclared, invalid or stale), 66 (`app secret list`: a required secret has no value), 67 (`app egress`: the egress terms cannot be consented to, because they moved or do not match what the manifest declares; nothing was consented) and 68 (`app egress`: the member consented to destinations and none is in force now; the list was printed).

### Approved egress for jobs (slice 3)

Described in [the section above](#approved-egress-for-jobs-step-4f-slice-3): off by default, and a job has no route out unless **all three** are in place: `egress.external_enabled = true` in `stratum.toml`, the `egress-jobs` service running from the two overlays (`compose.egress.yml`, `tenant-compose.egress.yml`) with `STRATUM_EGRESS_SOCKET_DIR` and `STRATUM_EGRESS_BRIDGE` set, and the administrator's approval of the application (`stratum application add --approve-egress external` or `stratum application egress <application> --external on`). A node that uses neither overlay is unchanged and has no process with a route out. The egress bridge is a host step with its own ownership and ACLs.

### Gateway and hub locks, registry, missing directories (G40, G41, H8)

- **Run on one rootless host at alpha.18:** G40 (a second gateway start under `CAP_CHOWN` alone was refused as already served, with both member sockets intact) and G41 (an attach for a member the gateway does not list was refused with the message that says why) passed; the stand-in model upstream and the alpha.17 workspace image with an overlay were used ([record](../docs/evidence/step-4f/alpha18-host-run.md)).
- **Locks.** The gateway and the hub no longer decide whether another copy is serving by connecting to its sockets, which root without `CAP_DAC_OVERRIDE` cannot do against another user's socket. Each takes an exclusive lock: the gateway on `<socket_dir>/.gateway.lock` and `<state_dir>/gateway.lock`, the hub on `<socket_dir>/.hub.lock`. The files are created 0600 at the first start and never removed; one open to group or others, or owned by another user, stops the start, so remove it. **A second start is now refused** with "already served" and touches nothing. After a crash the kernel drops the lock, and the next start replaces the stale sockets.
- **Library API** (`stratum-gateway`, not one of the published crates): `SocketError::AlreadyServing` is removed; the refusal is `StartError::Lock(LockError::AlreadyServed(_))`. `stratum-hub`'s `StartError::AlreadyServing` stays and now carries the lock file's path.
- **`context7` is no longer in the shipped registry.** It is gone from `deploy/workhorse/mcp.json`, and the catalogue drops the skill, because it named a service outside the node. An operator who wants it adds it to their own registry and its hosts to their own egress allowlist (the proxy's `--allowlist-file`).
- **A missing member directory is refused clearly.** A workspace whose member has no gateway or memory directory is refused with `409 mount_source_missing`, the runner's log names the setting, and the member is told to ask the operator. For the memory directory the fix is one host command per new member, before their first attach: `stratum-host.sh member-dirs --memory-dir <memory dir> --memory-user <the user that runs their stratum-memory> --member <member hex> --tenant-user <tenant user>` makes `<memory dir>/<member hex>` (owned by that user, group of tenant-mapped 65532, mode 0750); `check --memory-dir <memory dir> --member <member hex>` reports it. The runner cannot make it, because it has no mount of the memory directory. With the directory in place the member attaches with memory unavailable until their `stratum-memory` runs ([memory guide](../docs/guides/memory-grants.md), step 4), then connected. The script cannot list members: you name each one. See [`deploy/host/README.md`](host/README.md#member-directories-item-9).

### The published crates

`stratum-node-core`, `stratum-node-config` and `stratum-node-cli` move together, as always. `stratum-node-core` adds the manifest members `secrets` and `egress` (a struct literal of `Manifest`, `ApproveApplicationRequest`, `ApplicationView`, `CreateInstallationResponse` or `ConsentRequest` needs the new fields), the error codes `secret_undeclared`, `secret_invalid`, `secret_stale` and `terms_changed`, the job outcome `secret_missing` (an older client cannot read a job list that holds one), and the wire types of the secret and egress routes. `stratum-node-config` adds `egress.external_enabled`, `limits.egress_bytes_per_lease` and `limits.egress_bytes_per_tenant_day`. `stratum-node-cli` gains the `age` crate as a dependency, the commands `stratum app secret list|set|delete`, `stratum app egress`, `stratum application egress` and `application add --approve-egress`, and the exit codes 65 to 68. An alpha.17 node refuses a manifest that declares `secrets` or `egress`, as it refuses every unknown member.

## Upgrading from `0.1.0-alpha.16`

`0.1.0-alpha.17` moves the pinned pod server and carries a few small changes. The store (schema 7, no migration), the settings, the node's public configuration hash, the protocol and the published crates' interfaces do not change. **No member action is needed.** Upgrade the node project and the tenant project as before, the gate side first.

- **The pinned pod server is `solid-pod-rs-server` 0.5.0-alpha.28** (it was 0.5.0-alpha.26; the two releases in between are alpha.27 and alpha.28). The controller pins the exact version, so `/readyz` reports the pod as degraded until the `pod` image is the new one: bring the images up together. The archive's SHA-256 in `deploy/solid-pod-rs-server.sha256` equals the checksum in the crates.io index.
- **Pods created from now on are JSON-LD pods (alpha.27).** A new pod gets `profile/card.jsonld`, JSON-LD preferences and a recorded layout file that the pod server owns. Pods that already exist keep their layout; nothing is rewritten. Stratum's own `stratum profile init` and gate already use `profile/card.jsonld` (alpha.16).
- **A stricter key-case rule (alpha.28).** The pod server refuses a NIP-98 event whose `pubkey`, `id` or `sig` is not lower-case hex. Stratum's client and signer write lower-case hex, so members see no change. A third-party client that signs requests for a pod in upper case is now refused and must send lower case.
- **The profile card address.** The web page offers the card's public address only once the card exists.
- **`p521` 0.14.1** replaces 0.14.0, which was yanked (RUSTSEC-2026-0662).
- **Not in any image:** an RVF export sidecar (`sidecars/stratum-rvf`) is added to the repository as a workspace of its own. It is off by default and nothing starts it.
- **Rollback.** The store is unchanged, so bringing the alpha.16 images back works, and with them pod server alpha.26. One caveat: a pod created under the new server carries the layout record and JSON-LD documents that alpha.26 does not know. Roll back before any member is admitted on alpha.17, or treat pods created since as needing a check by hand.

## Upgrading from `0.1.0-alpha.15`

**Breaking: the profile card is JSON-LD at `profile/card.jsonld` (`application/ld+json`); `card_names_owner` takes the card URL; the gate serves a card unsigned only if it names its owner; a legacy `profile/card` is no longer published.**

The store (schema 7, no migration), the settings, the node's public configuration hash and the protocol do not change. The published crate `stratum-node-core` changes its interface (below), so the three crates move together.

- **Member action: run `stratum profile init` once after the node is upgraded.** The gate and the client move together. A client from before writes `profile/card`, which an alpha.16 gate does not serve; an alpha.16 client's `profile/card.jsonld` is a path an older gate does not match. Either mismatch leaves the card unpublished, never exposed. `stratum profile init` writes the JSON-LD card and its ACL (`profile/card.jsonld.acl`), leaves a customised card that names its owner alone, and notes a legacy `profile/card` without deleting it.
- **The card is plain JSON-LD, as JavaScriptSolidServer writes it.** One subject, `#me`, typed `foaf:Person`, with `owl:sameAs` set to `{"@id": "did:nostr:<pk>"}`. The WebID is `<origin>/pods/<pk>/profile/card.jsonld#me`. The gate's unsigned route is the exact `.jsonld` path. It fetches upstream with a fixed `GET` (also for `HEAD`) and `Accept: application/ld+json`.
- **The gate enforces ownership on what it serves.** It answers a card unsigned only if `card_names_owner` accepts it: strict parse with no repeated member name, depth at most 8, at most 64 KiB, no BOM, only allow-listed prefixes and JavaScriptSolidServer's link terms, `sameAs` as `{"@id"}` references only, and no `did:` value other than the owner's. Any other card gets the same 404 as a private one, logged `profile_not_owner`.
- **Interface change in `stratum-node-core`.** `card_names_owner(card, owner, card_url)` takes the card URL; new `profile_card` and `profile_acl` produce the JSON-LD forms.
- **A legacy Turtle `profile/card` is no longer published.** An unsigned request for it is 401 like any other path. Nothing is deleted; `stratum profile show` and `init` note one they find and say how to remove it.
- **`stratum profile show`** also prints whether the card names its owner.
- **Rollback.** The store is unchanged, so bringing the alpha.15 images back works; members' cards then need `stratum profile init` again from an alpha.15 client.

The contract is the "Amendment (0.1.0-alpha.16)" in [docs/expectations/step-3a.md](../docs/expectations/step-3a.md).

## Upgrading from `0.1.0-alpha.14`

`0.1.0-alpha.15` is a fix release. The store (schema 7, no migration), the settings, the node's public configuration hash, the protocol and the published crates' interfaces do not change, so it rolls back to `0.1.0-alpha.14` by bringing the older images back up. Behaviour changes in the controller (the node image) and the runner (the tenant project's runner image); every image is otherwise rebuilt only for the version it reports and the `ecdsa` update. Upgrade both projects, gate first as usual.

- **A job that exits before the node records it started keeps its exit code.** A job that finishes within milliseconds can exit before the runner answers the create. Its attempt is still ended as a lost claim that counts, and the job returns to `pending` for its retry (or `failed` once out of attempts), as before. Before, that attempt ended with no exit code; the code the runner read is now stored with the job in the same write, and the `lease.expired` audit record names it.
- **The runner logs project mounts added to the file as added.** At start the runner logged every workspace whose project mounts differed from the mounts file as holding mounts the file no longer grants, even when the file had only granted it a new one. It now logs a warning for mounts the file no longer grants (or now grants read-only) and an information line for mounts the file now grants that the workspace predates. Only the log changes: **a running workspace whose project mounts differ from the file in any way is still removed as the runner starts**, as before, and the member has the new mounts from their next attach.
- **Bind sources under a rootless daemon.** [deploy/host/README.md](host/README.md) and `compose.federation.yml` now note that a rootless Docker daemon keeps a private copy of `/etc` and `/run`, made when it started, so a bind source written there later, such as the federation CA file, is not found (`bind source path does not exist`). Keep such files under a path like `/var/lib`.
- **`ecdsa` 0.17.1.** The 0.17.0 release this was built on has been yanked upstream for a P-521 prehash fix. Stratum signs and verifies with secp256k1 only, so nothing it signs or verifies is affected; the update keeps the dependency audit passing.

## Upgrading from `0.1.0-alpha.13`

`0.1.0-alpha.14` adds browser origins, so that pages on other sites, such as a forum, may call members' pods and the admission routes from the browser, and stewards, keys other than the administrator's that may issue invitations within the free capacity ([contract](../docs/expectations/forum-tier.md)). **Nothing needs doing at the upgrade**: both are off until you configure them. With them off the gate answers every request byte for byte as `0.1.0-alpha.13` does, with one exception: `POST /api/v1/steward/invitations`, which `0.1.0-alpha.13` answered 404, is now refused by the gate while no steward is listed: 401 unless the request carries a valid signature, 403 `forbidden` if it does.

- **Three new settings**, applying without a restart: `node.browser_origins` (empty), `membership.stewards` (empty) and `membership.steward_invitation_ttl_secs` (86400). They are public, so **the node's public configuration hash changes** at the upgrade, the defaults included. Guided setup may set only the last.
- **Upgrade order.** Gate and controller come from the same release, gate first as usual. A new gate beside an old controller reads no origins (feature off); an old gate beside a new controller ignores them (feature off). A new gate beside an old controller forwards the steward route, which the old controller answers 404; an old gate answers it 404 itself.
- **Some removals and tightenings apply at once, even beside a restart.** If an apply mixes live settings with one that needs a restart (such as `listen.address`), the node keeps running the old configuration until the restart. For these settings only, a removal or tightening now applies at once: an origin removed from `node.browser_origins`, a steward removed from `membership.stewards`, `membership.invitations_enabled = false`, and a lower `membership.max_tenants`, `membership.invitation_ttl_secs`, `membership.steward_invitation_ttl_secs` or `limits.admission_requests_per_minute`. Additions and raised values wait for the restart. **Every other live change in a mixed apply still waits for the restart**, for example removing a `backup.age_recipients` entry, turning off `federation.egress_enabled`, `limits.max_pod_body_bytes`, `limits.max_outstanding_challenges`, the `limits.job_*` settings, `runner.*` and `membership.removal_grace_days`. To make one of those count at once, apply it on its own first, while no restart-class change is waiting: once one is waiting, a later apply also waits for the restart unless it undoes that change.
- **A configuration apply now wakes the gate at once.** A live setting the gate reads (the pod body limit, the admission rate, the browser origins) used to reach it at the end of its current long poll, up to 30 seconds later; it now reaches it as soon as the apply is made.
- **Rolling back.** `0.1.0-alpha.13` refuses a configuration that carries a key it does not know, so it will not start on a store whose configuration names `node.browser_origins`, `membership.stewards` or `membership.steward_invitation_ttl_secs`, and an older `stratum` client refuses such a document wherever it validates one locally. A node that never applied any of them rolls back as before. Once applied, a key stays in the configuration text even when set back to its default (an apply writes `browser_origins = []`), and no command deletes a key; rolling back then means restoring a backup taken before the first such key was applied. Take one (`stratum backup`) before you first set one. Invitations a steward issued are ordinary invitations to an older node.
- **The store does not change** (schema 7, no migration), and a steward's invitation is an ordinary row: the `invitation.issuer` column, which always held the administrator, holds the steward's key.
- **Project mounts, and a stricter rule for reusing a workspace.** The runner can bind chosen host directories into one named member's interactive workspace ([guide](../docs/guides/project-mounts.md)); it is off until you add the override file and a mounts file. Separately, a running workspace is now reused only if all its mounts match what the runner would give it today. With unchanged runner flags an upgrade reuses existing workspaces. If you change any workspace mount flag, each member's workspace is recreated at their next attach: their `tmux` sessions end; `/workspace`, `/cache` and mounted projects keep their contents.
- **A job limit lowered while a claim pass is running is honoured by that pass.** `runner.max_concurrent_jobs` and `runner.max_concurrent_jobs_per_tenant` were read once per pass; each claim now reads them.

### Letting a forum's pages in

```sh
stratum --key-file ./operator.nsec config apply --set node.browser_origins=https://forum.example
```

Several origins are separated by commas; `--set node.browser_origins=` (nothing after `=`) empties the list.

From then on a page on `https://forum.example` may send signed requests to `https://stratum.example/pods/…` and `/api/v1/admission/…`. It signs the node's URL, not its own; the gate checks the signature and membership exactly as for any client. List only sites whose pages you trust with your members' keys: a script on a listed site that holds a member's key can do in the browser whatever the key can do anywhere. Removing the entry takes effect at once. The tunnel or proxy in front must pass `OPTIONS` requests and the `Access-Control-*` and `Vary` fields unchanged.

### Naming a steward

```sh
stratum --key-file ./operator.nsec config apply --set membership.stewards=<64 hex digits of the steward's key>
```

The steward then issues invitations with `stratum steward invite <did> --origin https://stratum.example`, or from a listed origin's page, never more than `membership.max_tenants` less the members holding a slot and the invitations outstanding. A steward cannot revoke, list, suspend or remove; you do that. Taking a key out of the list stops its next request; invitations it issued stay redeemable until they expire (at most `membership.steward_invitation_ttl_secs`, one day by default) or you revoke them with `stratum invite revoke`. Each is in the audit log under the steward's key.

## Upgrading from `0.1.0-alpha.12`

`0.1.0-alpha.13` adds calendar schedules and fair limits for jobs, the first slice of Step 4f, and changes the store. The upgrade itself (a running node with a scheduled installation, migrated in place) has been run on a host ([record](../docs/evidence/step-4/step-4f-slice-1-host-run.md)); the clock half of SJ39 was run once at `0.1.0-alpha.19` and meets the reworded case, with which record belongs to which occurrence inferred from the code rather than read ([record](../docs/evidence/step-4/step-4f-slice-1-host-run.md#alpha19-sj39), [contract](../docs/expectations/step-4f.md)). Guide: [scheduled jobs](../docs/guides/scheduled-jobs.md).

- **The store moves to schema 7, one way.** The controller migrates `stratum.db` at its first start, in one transaction. An older controller refuses a schema 7 store, so take a backup (`stratum backup`) before the upgrade: going back means restoring it. The migration adds the schedule columns and six indexes on the job and lease tables, and nothing for the later slices of Step 4f (secrets, egress), which will each bring a migration of their own. Building the indexes reads every job and lease row once; how long that takes on a store of your size has not been measured.
- **Try it on a copy first.** The migration is tested on two stores written by `0.1.0-alpha.12`, one of them holding a current lease, federation peers and messages, memory grants, a withdrawn installation and a suspended member; every row came through in every column it had. It has not been run on a copy of a live node's store. Where the data matters, restore a backup into a scratch state directory, start the new controller on it there, and compare its members, installations and jobs with the live node's before upgrading the node itself. That rehearsal is advice; it has not been run either.
- **Compare how long your jobs run with how often they are scheduled**, on that copy, not on the live file: `SELECT installation_id, max(ended_at - claimed_at) FROM lease GROUP BY 1` beside `SELECT id, schedule_secs FROM installation WHERE schedule_secs > 0`. An installation whose runs take longer than its interval behaves differently after the upgrade (next item).
- **Upgrade order.** Gate, signer and proxy first, then the controller, as for Step 3b. The source of those three does not change in this slice (the gate's embedded web bundle does).
- **Two jobs of one installation no longer run together, and none queues.** Before, two periods of one installation, or two manual runs, could run at once. Now an installation runs one job at a time, for every kind of schedule, and while a job of it is waiting or running the scheduler makes no further job for it and a manual run is refused (409 `conflict`); a job that failed an attempt and waits for its retry counts as waiting. When the job ends, the latest period that ended meanwhile runs and the others are counted in one `schedule.missed` audit record (reason `overlap`). An interval installation whose runs take longer than its interval therefore runs back to back and misses periods; an application that relied on overlapping runs, or on a run for every period, no longer gets them.
- **Missed interval periods no longer become `skipped` jobs.** After downtime or a suspension, the periods that are not run are counted in one `schedule.missed` record (reason `downtime`) instead of one `skipped` job each. `skipped` jobs already in the store stay as they are. A member may now run a missed period by hand.
- **Jobs in flight at the upgrade.** Leases current when the old controller stops are recovered as before. Jobs of one installation that were running together run on until they end; the one-at-a-time rule holds from the first claim after that. After any controller start, the first job of each installation waits until the runner's list can show that the installation's previous container has stopped, which is at least 30 s after the start.
- **A member holds at most two running jobs by default** (`runner.max_concurrent_jobs_per_tenant`), where one member could hold every slot, and slots go to the member with the fewest running jobs first. With one member on the node and several installations, at most two now run at once: raise the setting to restore the old behaviour for that member.
- **A member may hold 16 installations** that are active or waiting for consent (`limits.installations_per_tenant`). A member already above it keeps what they have and cannot add.
- **Three new settings**, all applying without a restart: `limits.installations_per_tenant` (16), `limits.job_min_interval_secs` (300) and `runner.max_concurrent_jobs_per_tenant` (2). They are public, so **the node's public configuration hash changes** at the upgrade, the defaults included. A guided-setup plan may set them, as it may the other limits.
- **Existing installations keep their interval** and have no calendar schedule. Nothing about an installation changes beyond the two rules above.
- **Manifests.** A manifest may carry a `schedule` member. One without it is byte for byte what it was. A `0.1.0-alpha.12` node refuses a manifest that carries it.
- **Clients.** An older `stratum` works against a newer node, except that it cannot read a job list that holds a job skipped as `late`, which only an installation made with `--missed skip` can produce. A newer client's `--calendar`, and `app run` without `--period`, are refused by an older node with 400.
- **The web bundle** is rebuilt for the shared types and shows a calendar schedule's text. Nothing needs configuring.
- **Before opening the node to more than a few members, raise `runner.max_concurrent_jobs`.** The default is four slots. No figure for how a node behaves at the defaults has been measured.

## Upgrading from `0.1.0-alpha.11`

`0.1.0-alpha.12` adds the web front page and memory grants between federated nodes, and changes the store.

- **The store moves to schema 6, one way.** The controller migrates `stratum.db` at its first start. An older controller refuses a schema 6 store, so take a backup (`stratum backup`) before the upgrade: going back means restoring it.
- **Deleted rows are overwritten.** The store now opens with SQLite's `secure_delete` on.
- **Message size is measured as sent.** A federation message's content is limited to 4,096 bytes as it sits escaped inside the message, not as raw bytes. Content made largely of quotes, backslashes or control characters that used to be accepted and then refused by the peer's signer is now refused at once with status 400. `stratum-telemetry` sizes its messages the same way; upgrade it with the node.
- **The web front page.** The gate serves a page at `/` on the member listener. Nothing needs configuring. See [the guide](../docs/guides/web-surface.md).
- **Memory grants are off until configured.** They need the controller's `--memory-grant-dir`, a `stratum-memory` started with `--grant-socket` in a directory tree apart from the member's own socket, and peers that allow kinds 24510 and 24511 in both directions. The two kind numbers are provisional. See [the guide](../docs/guides/memory-grants.md). `deploy/compose.yml` mounts no grant directory.
- **The gate confines what a pod answers.** Every answer relayed from a pod carries `Content-Security-Policy: sandbox`, `nosniff` and `no-store`, and only a listed set of response fields is passed on.

## Upgrading from `0.1.0-alpha.10`

`0.1.0-alpha.11` is a fix release found by the first host run of alpha.10. Nothing in the schema, the protocol or the published crates' interfaces changes.

- **`stratum-hub` now works under its shipped unit.** The alpha.10 hub never started there, and with that fixed refused every per-connection session after the first. Replace the binary and restart the service (`systemctl restart`; `enable --now` leaves a running unit alone).
- **`stratum-memory --own-database`.** A member's private database that carries the `agentbox` table layout is read-only unless the sidecar is started with this flag (see the alpha.8 notes below). A sidecar from before `0.1.0-alpha.9` does not answer with `success`, and the decline recorder rightly does not count such an answer as stored, so upgrade the sidecars with the workspace image.
- `stratum-skills` and `stratum-memory` answer `--version`.

## Upgrading from `0.1.0-alpha.9`

`0.1.0-alpha.10` adds the decline recorder (`stratum-floor`), declared workspace tabs (`stratum-sessions`), the finished member skill store, the model gateway (`stratum-gateway`, optional and off unless configured) and meta as an opt-in profile feature. The schema (v5), the federation protocol and the published crates' interfaces are unchanged, so a node with no workhorse workspace needs only the new images. None of these has had its run on a host.

1. Load the new images and bring both projects up from the alpha.10 `deploy/` directory with the same env files and overlays.
2. **Per-slot directories must exist before the upgrade.** Where the runner is given `--workspace-auth-root`, `--workspace-cache-root` or `--workspace-member-skills-root`, an authorised wipe now empties `<root>/<slot>` and a reserve checks it, so `<root>/<slot>` must exist, owned by the workspace user, for every slot under each configured root (`stratum-host.sh add-slots` makes them; see [`deploy/host/README.md`](host/README.md#per-slot-directories-item-7) and [Upgrading from `0.1.0-alpha.20`](#upgrading-from-010-alpha20)). A slot whose directory is missing can be neither wiped nor reserved. A wipe also deletes the `env` file an operator wrote in the slot's credential directory, and resets the directory's mode to 0700.
3. **Workhorse workspaces** need a rebuilt workspace image carrying `stratum-floor` and `stratum-sessions` (the bundle command under [Host side](#host-side) names them). An older image keeps working: its attach script seeds the tabs as before and records no declines.
4. The signer serves administration ahead of signing requests waiting on a key's lock. No configuration changes.

## Upgrading from `0.1.0-alpha.8`

`0.1.0-alpha.9` adds the workspace profile and the MCP hub, and stops `stratum-memory` writing to a shared memory corpus it does not own. The controller, signer, gate, pod, runner, schema (v5) and the published crates' interfaces are unchanged, so a node with no workhorse workspace needs only the new images.

1. Load the new images and bring both projects up from the alpha.9 `deploy/` directory with the same env files and overlays.
2. **`stratum-memory` on a shared schema is now read-only.** Where the memory sidecar is pointed at an existing corpus (`agentbox` schema mode), `memory_store` and `memory_delete` are refused with `success: false`; reads hide expired rows, and the namespace `"*"` leaves out the protected namespaces. Writes belong to the corpus's own governed server, reached through the hub (below). `--unsafe-shared-writes` restores the old behaviour and logs a warning at start. A memory sidecar on its own `stratum` schema is unaffected. A member's private database that carries the `agentbox` layout is **not** recognised as the server's own by its layout: from `0.1.0-alpha.11` start that sidecar with `--own-database`, or its writes are refused. Reading a shared schema needs PostgreSQL 16 or later.
3. **Workhorse workspaces** need a rebuilt workspace image (the projector, the attach script and `/etc/stratum/profile.toml` are baked in) and, for the servers the node's hub runs, `stratum-hub` on the host: see [Host side](#host-side), step 6. Each of the eight [hub services](../docs/crates/stratum-skills.md#individual-hub-services) now has a separate profile feature at `http://stratum-hub:9720/<name>/mcp`. Rebuild combined member profiles alongside the workspace image. Review `/workspace/.stratum/projection-report.json` after reattaching to see which residents were omitted and why.
4. The projector's state file is migrated on the first attach: what the earlier version wrote stays owned by the projector, and what the member added stays theirs.

The profile, the hub and the shared-memory rule are built and tested but have not had their run on a host; the contract and its open host cases are in [Step 4b slice 2 expectations](../docs/expectations/step-4b-profile.md).

## Upgrading from `0.1.0-alpha.7`

`0.1.0-alpha.8` bounds federation storage. The controller keeps sent and received federation messages for 7 days, refuses inbound wraps older than 6 days (a relay replays everything it holds on every reconnect), and lists at most the newest 1024 rows and 1 MiB per direction. Only the node project's images change; the runner, workspace images, schema (v5) and published crates' interfaces are the same.

1. Load the new node-project images into the node daemon.
2. Bring the node project up from the alpha.8 `deploy/` directory with the same env file and overlays. The tenant project can stay on its alpha.7 directory, so running workspaces are not restarted.
3. A node offline for more than 6 days misses the federation messages sent to it in that time.

## Upgrading from `0.1.0-alpha.6`

`0.1.0-alpha.7` carries LAN federation, interactive workspace attach and the memory sidecar (steps 4a to 4c), and the runner's optional workspace extras: sidecar and skill-store mounts, a per-slot `/cache`, extra host names and sizing flags, all off unless their `STRATUM_WORKSPACE_*` variables are set (see [Workhorse profile](#workhorse-profile-single-operator-workstation)). The published crates gain the attach and federation types; nothing existing changes shape. The state volumes, keys and configuration are untouched, so the node keeps its identity and revision.

1. Load the new images: the node project's into the node daemon, the tenant project's (`stratum-runner`, `stratum-report`) into the tenant daemon, with `stratum-host.sh prepare --image <alpha.7 tenant archive>` for the second.
2. Bring both projects up from the alpha.7 `deploy/` directory. `/readyz` then reports `0.1.0-alpha.7` and the build lock of the new `deploy/Cargo.lock`.
3. A workstation node that wants the workhorse workspace follows the section below; a node that sets none of the new variables runs the same workspace as before.

The alpha.5 to alpha.6 step (the tenant cgroup slice drop-in from `stratum-host.sh prepare`) still applies to a host coming from alpha.5.

## Host preparation (3b-2)

The bridges, the tenant daemon user and its rootless daemon are prepared by root on the host with `deploy/host/stratum-host.sh`: `check`, then `prepare --dry-run`, then `prepare`, then `check` again. [`deploy/host/README.md`](host/README.md) has the arguments, what each item creates and how `undo` reverses it; its "Paths the script derives" table gives the two bridge paths the env files above must use. **Removing slots on a node in service:** `undo --project` no longer touches the lease bridge, the runner bridge or the project directory (it prints `kept (in service)` and exits 0 for them) unless you pass `--with-bridges`, and then it refuses any bridge a container on the tenant, node or rootful daemon still mounts, and every bridge if a daemon cannot be listed. To take one free slot out of a running project, use `stratum-host.sh remove-slots --slot slotN` (`--dry-run` first: its last line lists the directories it would remove): it removes only the named slots and their empty per-slot directories, keeps a slot that holds data or a marker, and then you drop the slot from `STRATUM_SLOTS` in the tenant env file and recreate the runner. Wipe a member's workspace first (`stratum member wipe-workspace`); the script never deletes a member's files. Nothing host-specific (users, UIDs, the bridge parent, the tenant runtime directory) is written in either Compose file: each is a variable.

## The tenant project (3b-2)

`deploy/tenant-compose.yml` runs `stratum-runner serve` on the tenant daemon. Start it as the tenant daemon user, from the host shell, with that user's Docker context (its `DOCKER_HOST` points at the tenant daemon's socket). Its env file, also outside the repository:

```sh
STRATUM_NODE_DID=did:nostr:<node>                      # stratum status shows it
STRATUM_LEASE_BRIDGE=<bridge-parent>/<project>/lease   # the same value as the node project's
STRATUM_RUNNER_BRIDGE=<bridge-parent>/<project>/runner # the same value as the node project's
STRATUM_TENANT_DOCKER_SOCKET=<tenant runtime dir>/docker.sock
STRATUM_TENANT_CGROUP_SLICE=<the tenant user manager's container slice>
# Optional ceilings; the defaults are the contract's. Keep them equal to the
# node's limits.job_max_* settings.
# STRATUM_RUNNER_MAX_CPUS=4
# STRATUM_RUNNER_MAX_MEMORY_BYTES=4294967296
# STRATUM_RUNNER_MAX_PIDS=512
# STRATUM_RUNNER_MAX_TMP_BYTES=1073741824
```

```sh
docker compose -f deploy/tenant-compose.yml --env-file <tenant env file> up -d
docker compose -f deploy/tenant-compose.yml --env-file <tenant env file> logs runner
```

The runner refuses to start if the tenant daemon reports `live-restore` on, a cgroup version other than 2, a cgroup driver other than systemd, or no `seccomp` in its security options. The node's `/readyz` reports whether the controller reaches `runner.sock`.

### Job images

The report application and the test probe are job images, built from this repository on the node's daemon and loaded into the tenant daemon by the administrator, as the tenant daemon user (contract, "Catalogue, manifest, consent"; host preparation item 8, which `prepare --image` also does):

```sh
docker build -f deploy/Dockerfile --target report -t stratum-report:0.1.0-alpha.11 .
docker build -f deploy/Dockerfile --target probe  -t stratum-probe:0.1.0-alpha.11 .
docker save -o <archives>/report.tar stratum-report:0.1.0-alpha.11
docker save -o <archives>/probe.tar  stratum-probe:0.1.0-alpha.11
# then, as the tenant daemon user:
docker load -i <archives>/report.tar
docker image inspect --format '{{.Id}}' stratum-report:0.1.0-alpha.11   # the image ID to approve
```

Neither image declares a `VOLUME` (the runner and approval refuse one that does). Each has a manifest in `crates/stratum-report/manifests/` (`report.json`, `probe.json`); its `image_id` is a zero digest until the image is built. Put the loaded image's ID in before approving:

```sh
jq --arg id "$(docker image inspect --format '{{.Id}}' stratum-report:0.1.0-alpha.11)"    '.image_id = $id' crates/stratum-report/manifests/report.json > <manifest out>
stratum --key-file ./operator.nsec application add <manifest out>
```

The probe, run with no command (as the runner runs every job), reads `reports-input/probe-plan.json` from the owner's pod, a JSON list of probe argument lists such as `[["mountinfo"], ["net"], ["refusals"], ["exit-with", "0"]]`, and writes each outcome to `probe/<installation>-<period>-<n>.json`, because a job container's output is not kept (logging is off). The report pauses between its read and its write while `reports-input/stratum-report.pause` exists (for the withdrawal tests), and between its write and its result report while `reports-input/stratum-report.pause-result` exists (for the crash after the result write).

## Workspace slots (3b-3)

The [real-slot trial](../docs/evidence/step-3/step-3b3-host-trial.md) used alpha.6 images with the host installer from `94ce9b6`. For new slots on btrfs use that installer or later so ext4 formatting preserves the preallocated backing file.

A workspace is a directory a member's jobs keep between runs: one slot per member, of a fixed usable size, mounted into that member's job containers at `/workspace` and into nobody else's. A node has none until root makes them. Without slots everything above runs unchanged, and an installation that asks for a workspace is refused with `workspace_unavailable`.

Workspaces are not in any backup, and the operator, who has root on the host, can read them. The client says so before a member agrees.

**1. Make the slots (root, once).** `deploy/host/stratum-host.sh add-slots` makes each slot a preallocated ext4 image of its own, so a member who fills theirs cannot take space from another or from the host. [`deploy/host/README.md`](host/README.md#slot-creation-item-7) has the arguments.

```sh
sudo -E deploy/host/stratum-host.sh add-slots \
    --slot-dir <slot-dir> --workspace-root <workspace-root> --slots <count> --usable-size <size>
```

It ends by printing the two values the next step needs.

**2. Set the size on the node.** `limits.workspace_bytes_per_tenant` is the usable size every slot must show when empty. It must be the `--usable-size` the slots were made with, in bytes: a slot that shows less is never given to anyone. The default is 10 GiB.

```sh
stratum --key-file ./operator.nsec config apply --set limits.workspace_bytes_per_tenant=<bytes>
```

**3. Tell the runner.** Two more lines in the tenant project's env file:

```sh
STRATUM_WORKSPACE_ROOT=<workspace-root>   # the --workspace-root given to the host script
STRATUM_SLOTS=slot0,slot1,slot2           # the slot names, as add-slots printed them
```

`STRATUM_SLOTS` here is the list of names. The host script's variable of the same name is a count, and belongs to the host env file only.

**4. Restart the tenant project with the override**, as the tenant daemon user:

```sh
docker compose -f deploy/tenant-compose.yml -f deploy/tenant-compose.workspace.yml \
    --env-file <tenant env file> up -d
```

The override gives the runner the workspace root as one more mount and the three flags that name the slots. Always give both files, in this order: with the base file alone the runner starts without slots. After adding slots later, set `STRATUM_SLOTS` to the longer list and run the same command again. No service of the node project mounts the workspace root.

**5. Check.** Within about 30 seconds the node records the slots:

```sh
stratum --key-file ./operator.nsec workspace list
```

Each slot is one line: its state (`free`, `reserved`, `assigned`, `wipe_pending`, `quarantined`), its owner and generation, its usable size, and what the runner last reported about it.

### What a member sees

`stratum app install <application> --workspace read|write` shows, before it asks, the least usable size the node gives and that workspaces are not backed up. After consent it prints the slot and its exact usable size. If the runner could not be reached at that moment the command exits 45 and says whether the consent was recorded; running the same command again with the `--operation-id` it printed finishes it.

### A quarantined slot

The runner writes a marker beside each slot, naming the owner it belongs to. The node compares every marker with its own record every 30 seconds, and quarantines a slot when the two disagree or the slot's filesystem is not what it was: not mounted, not ext4, another owner, another size. This is what happens to a slot that was not mounted at boot, and to a slot whose owner a restored backup does not know. A quarantined slot is mounted into nobody. Nothing is deleted, and nothing happens to it until the administrator decides:

```sh
stratum --key-file ./operator.nsec workspace list            # the cause, and whom the marker names
stratum --key-file ./operator.nsec workspace reinstate <slot>   # give it back, contents unchanged
stratum --key-file ./operator.nsec member wipe-workspace --slot <slot> --quarantined   # or empty it
```

`reinstate` is for a host fault that has been put right, such as a slot root has mounted again. The node agrees only when the marker still names the owner the slot was quarantined with and the runner reports no problem; otherwise it answers `workspace_mismatch` (exit 50).

### Wiping a workspace

A member's slot outlives their membership. After [remove and purge](#suspend-remove-and-purge-a-member) it waits for a wipe, and until then the same key cannot be invited again (`workspace_present`, exit 47):

```sh
stratum --key-file ./operator.nsec member wipe-workspace did:nostr:<member>
```

The wipe deletes everything in the slot and frees it. It cannot be undone. It runs as a one-off container on the tenant daemon with the job's own identity and only that slot mounted, so it cannot follow a link out of the slot or cross into another. Where the node keeps a slot's credentials, cache or member skills in per-slot directories outside the slot (`STRATUM_WORKSPACE_AUTH_ROOT`, `STRATUM_WORKSPACE_CACHE_ROOT`, `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT`), that slot's directory under each is mounted too and emptied in the same way, and the slot is freed only when each of them is empty as well: the directories stay, their contents go, including an `env` file you wrote there. The node refuses it while any container of that member, or any container that mounts the slot, still exists (`workspace_in_use`, exit 48): finished containers are removed within about 30 seconds, then send the same request again. If the wipe meets an entry it cannot remove, such as a filesystem mounted inside the slot, it stops and names the entry (`workspace_wipe_incomplete`, exit 49); what was already deleted stays deleted, and the same command continues once the cause is cleared.

A wipe of many files can take minutes; the client waits up to 40. If the answer is lost, the same command with the same `--operation-id` attaches to the wipe that is running.

## Workhorse profile (single-operator workstation)

A node whose one operator works in their workspace all day can give its workspace worker the full toolset, the node's sidecars and the approved skills, while a multi-tenant node keeps the slim worker. Every part below is optional and off by default: a node that sets none of it creates exactly the `workspace/1` worker described above.

| Part | What it is | Where |
|---|---|---|
| Workhorse image | A trusted toolchain image or a local Nix bundle supplies the coding harnesses, compilers, language runtimes, document and media tools. Check the bundle report for optional commands. | `deploy/Dockerfile.workspace.workhorse`, `deploy/workhorse/tools.toml` |
| Skill store | Project workflows, content-addressed and read-only at `/run/skills`, with their requirements in the index | `stratum-skills build`, project catalogue |
| Discovery | Six pinned skills in every harness's own skill directory; the rest through the `stratum-skills` MCP server (`skills_search`, `skills_load`, `skills_list`), which leaves out a skill that cannot work here and says why | `stratum-skills project`, `stratum-skills serve` |
| Member applications | The member’s approved installations use private sockets under `/run/member-apps`. A grant selects the tools available to that member. | [Per-member workhorse stores](../docs/guides/pod-applications.md#per-member-workhorse-stores) |
| Optional shared services | Every workspace with the shared socket directory can use the configured relay routes. The example enables none. | `stratum-sidecar-relay`, `deploy/host/stratum-sidecar-relay.service`, `deploy/examples/sidecars.example.toml` |
| MCP registry | The servers every harness gets on attach, merged into each harness's own config without touching servers the owner added | `deploy/workhorse/mcp.json` |
| Profile | Features that depend on a service on the node (the hub's servers, optional single-owner memory), and the floor's decline recorder, each with the servers, hooks, settings and instruction text it adds. Applied on attach under an ownership ledger; a feature whose service does not answer is left out whole and reported | `deploy/workhorse/profile.toml`, `stratum-skills project --profile`, [`stratum-skills`](../docs/crates/stratum-skills.md) |
| Hub | A host daemon that runs stdio MCP servers and serves them over Unix sockets in the sidecar directory, so the credentials stay on the host. Shared servers answer at `http://stratum-hub:9720/<name>/mcp`; a stateful server gets its own socket and one process per connection | `stratum-hub`, `deploy/host/stratum-hub.service`, `deploy/examples/hub.example.toml`, [`stratum-hub`](../docs/crates/stratum-hub.md) |
| Model gateway | A host daemon that holds the API keys of the node's model routes and gives each member a socket with the routes granted to them and their budgets. The member's own socket directory is mounted at `/run/gateway` in that member's workspace only; the attach script bridges it to `127.0.0.1:8119`. Run on a host against a stand-in model ([alpha.17](../docs/evidence/step-4c/alpha17-host-run.md), [alpha.18](../docs/evidence/step-4f/alpha18-host-run.md)) and, at alpha.20, a self-hosted model on a private network the node was allowed to reach, with one harness, `opencode` ([alpha.20](../docs/evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)) | `stratum-gateway`, `deploy/host/stratum-gateway.service`, `deploy/examples/gateway.example.toml`, `STRATUM_WORKSPACE_GATEWAY_DIR`, [`stratum-gateway`](../docs/crates/stratum-gateway.md) |
| Cache | A per-slot directory at `/cache` for cargo, npm, uv and pip caches and temporary build files, outside the fixed-size slot | `STRATUM_WORKSPACE_CACHE_ROOT` |
| Member skill store | A per-slot directory at `/var/lib/stratum-skills-member`, writable by the member, for skills added on the running node; unreviewed, and with no size limit. See [Adding a skill on a running node](#adding-a-skill-on-a-running-node) | `STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT` |
| Check | Inside the worker, every skill is judged against what is really there: commands on `PATH`, each sidecar end to end, each MCP server's `initialize` and `tools/list`, credentials. The report is `/workspace/.stratum/skills-check.md` | `stratum-skills check` |
| Multi-repo workspaces | [meta](https://github.com/gitkb/meta) built into the image from a pinned commit, only when the image is built with `--build-arg WITH_META=1`. Its MCP server reaches every harness through a filter that grants the tools that only look; committing, pushing and running commands are granted group by group in the profile. Worktree sets go under `/workspace/meta-sets` and meta's own folder is `/workspace/.stratum-auth/meta`. Run on one host on a labelled overlay image, not the release image; the harness, network and plugin-in-workspace halves were not run ([record](../docs/evidence/multi-repo-workspaces/alpha19-host-run.md)) | `WITH_META` in `deploy/Dockerfile.workspace.workhorse`, the feature `meta` in `deploy/workhorse/profile.toml`, `deploy/workhorse/meta-tools.toml`, [multi-repo workspaces](../docs/guides/multi-repo-workspaces.md) |
| Tabs | The tmux tabs a workspace opens, declared in one file and applied on attach without ending a running tab. A member reorders, disables and adds tabs in a file of their own in `/workspace/.stratum-auth`. Run on a host, a member's own tabs included ([alpha.10](../docs/evidence/step-4b/alpha10-host-run.md), [alpha.17](../docs/evidence/step-4b/alpha17-host-run.md)); the fallback on an image without the binary (T30) and the job's isolation from the member's file (T31) passed at alpha.20 ([alpha.20](../docs/evidence/step-4f/alpha20-host-run.md#alpha20-acceptance)) | `deploy/workspace/sessions.toml`, `stratum-sessions apply`, [`stratum-sessions`](../docs/crates/stratum-sessions.md) |

Use a private application binding for browser automation, model access and other tools with member-specific permissions. The raw TCP relay cannot check application grants or account for usage. Remove any equivalent shared route when migrating a private tool. Check the existing host configuration separately. Updating the example leaves installed files unchanged.

For a service intentionally shared with every workspace, configure one fixed destination in `/etc/stratum/sidecars.toml`. Choose `connect = "host:port"` for a TCP service or set both `container` and `container_port` for a listener on a container’s loopback. The latter requires root. The relay checks the container identity through Docker on every connection. Reserve `stratum-hub` for the hub daemon. Add one loopback entry per selected name in `STRATUM_WORKSPACE_EXTRA_HOSTS`, avoiding Docker DNS at 127.0.0.11.

### Governed memory on a single-owner host

The standard workhorse uses the member’s private `stratum-memory` bridge at `/run/memory/memory.sock`. Neither the base profile nor the example hub connects to the governed corpus. Keep that corpus offline on multi-member nodes. A private profile cannot restrict direct access to a socket in `/run/sidecars`.

**Existing installations** should inspect `stratum-hub --check --config /etc/stratum/hub.toml`, the raw relay configuration, the mounted directory and any routes to the corpus under other names. Look for `estate-memory.sock` and `shared-memory.sock`. Before admitting another member, withdraw the governed service from the shared hub and stop its sessions. Verify that other members cannot reach it. Rebuild the image and any combined profiles without the feature, then reattach. Check the projection report and review personal harness settings separately. Projection removes its own managed entries. It cannot revoke a socket or remove a member’s own settings.

**Single-owner opt-in** requires an existing authorised governed stdio service. Keep the current writer in charge until the [D16 transfer checks](../docs/design/agentbox-retirement.md) pass. Verify the host is dedicated to this owner and that no other workspace or account can reach the socket directory. Use a private build directory outside the checkout.

```sh
umask 077
owner=$(mktemp -d)
cat deploy/workhorse/profile.toml deploy/examples/owner-memory.profile.inc.toml > "$owner/profile.toml"
stratum-skills profile check --profile "$owner/profile.toml" --mcp deploy/workhorse/mcp.json
```

Use that profile in place of `deploy/workhorse/profile.toml` for the dedicated image and as the base for any combined store. Append `deploy/examples/owner-memory.hub.inc.toml` to a private copy of the dedicated hub configuration. Supply the actual absolute command and unprivileged account. Keep credentials in a protected host environment file. Check the resulting file with `stratum-hub --check --config PATH` and verify the planned `shared-memory.sock`. After authorised activation, confirm the owner’s projection and test isolation before relying on it.

### Building it

Build the static workspace binaries for the worker architecture from a clean Stratum checkout. Set `SKILLS` to the project's reviewed directory containing its own `catalogue.toml`. Use fresh destinations for `STORE` and `CTX`. The bundler replaces an existing context directory.

```sh
T=x86_64-unknown-linux-musl   # use aarch64-unknown-linux-musl on arm64
cargo build --locked --release --target "$T" -p stratum-skills -p stratum-egress -p stratum-floor -p stratum-recall -p stratum-sessions -p stratum-animate
B=target/$T/release
"$B/stratum-skills" build --strict --source "$SKILLS" --catalogue "$SKILLS/catalogue.toml" --out "$STORE"
```

See [member stores](../docs/guides/pod-applications.md#per-member-workhorse-stores) for application bindings. Build these per member. Keep the shared image free of bindings and credentials.

#### Workhorse toolchain images

For routine workspace builds set `TOOLCHAIN_IMAGE` to a trusted, architecture-matched registry reference ending in `@sha256:` and the 64 lowercase hex digits of its manifest digest. The staging machine needs only the binaries and deployment files. It can run without a Nix store or the legacy checkout. The Docker builder needs access to the registry. Pinning fixes the content. Obtain the reference from a trusted release because the workspace executes these tools and sources their environment.

```sh
"$B/stratum-skills" bundle --toolchain-image "$TOOLCHAIN_IMAGE" \
  --template deploy/Dockerfile.workspace.workhorse --out "$CTX" \
  --binary "$B/stratum-ws-bridge" --binary "$B/stratum-skills" --binary "$B/stratum-floor" --binary "$B/stratum-recall" --binary "$B/stratum-sessions" \
  --binary "$B/stratum-animate" \
  --etc deploy/workhorse/mcp.json --etc deploy/workhorse/profile.toml --etc deploy/workhorse/meta-tools.toml \
  --etc deploy/workspace/tmux.conf --etc deploy/workspace/sessions.toml \
  --etc deploy/workspace/stratum-workspace-attach.sh
```

The bundle must include both `deploy/workhorse/mcp.json` and `deploy/workhorse/profile.toml`; the image build fails without either. The member's memory server, `stratum-memory`, is declared by the profile's `member-memory` feature, not by the registry, so it is offered to harnesses only while `/run/memory/memory.sock` answers, and a single-pool include can replace it. A private registry copy made from an older release still lists `stratum-memory`: delete that entry, or every attach reports the server as a clash between the registry and `member-memory` and writes it nowhere.

The generated Dockerfile imports only `/nix/store`, `/opt/stratum/bin` and `/etc/stratum/toolchain.env`. The worker supplies its own runtime user, attach script, permissions, profile and registry. Additional workspace binaries supplied with `--binary` must be self-contained or have their dependencies in the selected image. The bundler records the reference in `bundle-report.txt`. It makes no registry requests. The Docker build resolves the digest and checks the worker commands as UID 65532.

The workhorse image installs the PostgreSQL client (`psql`) and ShellCheck from Debian alongside Git and tmux. Both must start as the runtime user for the build to pass. They need no Nix inputs on the build host. Installing the client does not configure a database connection or give the workspace network access.

#### Producing a toolchain

On a trusted Linux build host, provision the tools listed in [tools.toml](workhorse/tools.toml) on PATH from the Nix store. The manifest names required commands. Missing optional commands appear in the report. Review the ffmpeg sibling settings for the builder's packaging. For unwrapped builds use plain `ffmpeg` and `ffprobe`. Each exported variable in `env.pass` must point into the store or be unset. Its store entry joins the closure. Use a fresh `TOOLS_CTX` directory.

```sh
"$B/stratum-skills" bundle --tools deploy/workhorse/tools.toml \
  --template deploy/Dockerfile.workhorse.toolchain --out "$TOOLS_CTX"
cat "$TOOLS_CTX/bundle-report.txt"
```

The default toolchain drops torch, triton and the CUDA Python packages (`prune_env` in the tools file), because a workspace has no GPU unless the runner is given one (`STRATUM_WORKSPACE_GPUS`; see [the guide](../docs/guides/workspace-defaults.md#a-gpu-in-the-workspace)). For a GPU node add `--keep-gpu-packages` to this command; the report then says which layers kept them. Build and pin that toolchain separately from the default one.

Review the report, licence terms, tool versions and generated environment before building and releasing this scratch image in your registry. Record its immutable manifest digest for the worker builds above. This image contains executable dependencies. Keep it separate from member data. To build a single workspace directly on the Nix host, replace `--toolchain-image "$TOOLCHAIN_IMAGE"` with `--tools deploy/workhorse/tools.toml` in the worker command.

[The compatibility manifest](workhorse/tools-compat.toml) preserves the previous host-specific tool list for direct comparison only. Its Mermaid wrappers require the legacy checkout. The portable list omits those wrappers and the old prose, paper, statistics, video, drafting, vault and CAD tools. Keep workflows that rely on them on the compatibility build until their replacements pass their own checks.

For multi-repo workspaces, build the image with `docker build --build-arg WITH_META=1`: a builder stage then fetches meta at the commit pinned in the image definition (`META_COMMIT`, with `META_VERSION`), checks that what it checked out is that commit and that version, and builds it with the lock file the commit carries. That stage needs the network at build time, for the repository and for its crates. Without the argument the stage is not built and the image carries no meta. The stage was built on one host, with `--locked`, in the pinned Rust image and laid over an existing workspace image ([record](../docs/evidence/multi-repo-workspaces/alpha19-host-run.md)); the workhorse image itself has not been built with it. To move the pin, change both arguments together, rebuild, and confirm the tool names with `stratum-skills tool-filter --tools /etc/stratum/meta-tools.toml --audit -- meta-mcp` inside a workspace. See [multi-repo workspaces](../docs/guides/multi-repo-workspaces.md).

Build the workspace image in the tenant daemon from a copy of `$CTX` it can read, and set `STRATUM_WORKSPACE_IMAGE` to its ID.

### Host side

1. Copy the store to the host (`/var/lib/stratum/skills`, root-owned, world-readable) and point the egress proxy at the hosts the skills need: add `--allowlist-file /var/lib/stratum/skills/egress-allowlist.txt` to `stratum-egress-proxy`.
2. Skip the relay for a workspace using only private applications. For shared TCP routes install `stratum-sidecar-relay` and its unit. Start with `deploy/examples/sidecars.example.toml`, set `socket_owner` to the tenant-mapped 65532 and enable only the reviewed targets. Run `stratum-sidecar-relay --check --config /etc/stratum/sidecars.toml` before starting the unit. Empty output means no targets. The relay permits 512 concurrent connections across the host and closes idle streams after `idle_timeout_secs` (default 3600).
3. Make the cache and credential directories of every slot, each owned by the tenant-mapped 65532 and mode 0700: `<cache-root>/<slot>` and `<auth-root>/<slot>`. Make them for every slot, used or not, and keep them when a member leaves: a wipe of the slot empties them, and a slot whose directory is missing can be neither wiped nor given to a member. Move anything already in the slot's `.stratum-auth` into the credential directory and leave the slot's copy empty.
4. Add to the tenant env file, then recreate the runner with the three tenant files and `deploy/tenant-compose.defaults.yml`:

   ```sh
   # STRATUM_WORKSPACE_SIDECAR_DIR=/var/lib/stratum-sidecars   # only for the shared relay or hub
   STRATUM_WORKSPACE_SKILLS_DIR=/var/lib/stratum/skills
   STRATUM_WORKSPACE_FLOOR_FILE=/etc/stratum/floor.md                         # optional; see the floor step above
   STRATUM_WORKSPACE_CACHE_ROOT=/var/lib/stratum-cache
   STRATUM_WORKSPACE_AUTH_ROOT=/var/lib/stratum-auth                          # harness logins and secrets, outside the slot
   # STRATUM_WORKSPACE_EXTRA_HOSTS=shared-docs:127.0.10.1      # only with the matching route
   # STRATUM_WORKSPACE_GPUS=nvidia.com/gpu=0                   # opt-in GPU, CDI names; single-owner nodes
   STRATUM_WORKSPACE_CPUS=32  STRATUM_RUNNER_MAX_CPUS=32                      # and the memory, pids and tmp pairs
   ```

   To include private pod applications, follow [per-member workhorse stores](../docs/guides/pod-applications.md#per-member-workhorse-stores) before switching from `STRATUM_WORKSPACE_SKILLS_DIR` to `STRATUM_WORKSPACE_BINDINGS_ROOT`. Use the matching source-built runner with this Compose override.

   The worker sizes are still capped by the runner's own `STRATUM_RUNNER_MAX_*` ceilings, so raise both.
5. Workspace credentials a skill or MCP server needs (for example a project API key) go in `<auth-root>/<slot>/env` (the worker's `/workspace/.stratum-auth/env`) as `KEY=value` lines, mode 0600. The attach script loads it and passes the names to the tmux panes; nothing is baked into the image.
   The current registry omits the legacy email gateway. Keep mail credentials on the operator service. To enable mail, use a reviewed project replacement with a private application binding. When migrating an existing installation, rotate its old bearer token, remove the legacy variable from the workspace environment and review existing assistant settings for copies. Rebuilding the image does not remove credentials from persistent homes.
6. For the profile's hub features, install `stratum-hub` (a static binary: `cargo build --release --target x86_64-unknown-linux-musl -p stratum-hub`) and `deploy/host/stratum-hub.service`. Write `/etc/stratum/hub.toml` from `deploy/examples/hub.example.toml` with the same `socket_dir` and `socket_owner` as the relay, check it with `stratum-hub --check --config /etc/stratum/hub.toml`, and start the unit. Set `STRATUM_WORKSPACE_SIDECAR_DIR` to the hub socket directory. Add `stratum-hub:<a free 127.0.10.x>` to `STRATUM_WORKSPACE_EXTRA_HOSTS` and recreate the runner. Check the profile before it goes into an image, because an invalid profile stops projection in every workspace that carries it: `stratum-skills profile check --profile deploy/workhorse/profile.toml --mcp deploy/workhorse/mcp.json`. On an arm64 host use `aarch64-unknown-linux-musl` in place of `x86_64-unknown-linux-musl`.

   **Check shared provider access before attaching members.** The default workhorse profile omits the legacy DeepSeek and Perplexity hub routes. Use private application bindings for member-scoped reviews and searches. For an explicitly approved compatibility installation, append only the required [DeepSeek consultant](examples/consultant-deepseek.profile.inc.toml), [Perplexity tools](examples/perplexity.profile.inc.toml) or [Perplexity consultant](examples/consultant-perplexity.profile.inc.toml) fragment to a private profile. Rebuild the workspace and any combined member profiles, restart discovery and reattach.

   Removing a feature leaves the underlying shared listener reachable. Review `stratum-hub --list-servers --config /etc/stratum/hub.toml` and compare it with the intended deployment. Remove retired services and aliases from the hub and any separate relays. After migrating consumers, stop old sessions and revoke unused credentials. Review personal harness settings separately. An [exact server set](../crates/stratum-hub/README.md#review-the-server-set) can guard daemon startup. For a host approved to expose only web-researcher and ruvnet-brain, use a systemd override like this after verifying the installed binary supports the option.

   ```ini
   [Service]
   ExecStart=
   ExecStart=/usr/local/bin/stratum-hub --config /etc/stratum/hub.toml --expect-servers resident:web-researcher,resident:ruvnet-brain
   ```

   Run the same command with `--check` before scheduling a restart. A mismatch prevents the entire hub from starting.

7. Optional: write the node's floor instruction file, for instance from `deploy/examples/floor.example.md`, as a root-owned regular file that is not a symlink, 1 byte to 64 KiB, mode 0644 (the runner refuses group- or world-writable files). Set `STRATUM_WORKSPACE_FLOOR_FILE` to its path in the tenant env file (step 4) and recreate the runner with the floor override named below. The runner mounts it read-only into every workspace container (never a job) at `/etc/claude-code/CLAUDE.md`, Claude Code's managed-policy path, which every session and subagent loads and a member cannot exclude, and at `/etc/stratum/floor.md` for other harnesses' instructions to point at. A member cannot alter or unmount it: the mount is read-only, the workspace user is 65532 without capabilities (so it cannot remount or unmount), the root filesystem is read-only and `no-new-privileges` is set. The runner checks the file when it starts and never logs its content. Under Compose the runner is itself a container, so add `-f deploy/tenant-compose.floor.yml` to the tenant files and set `STRATUM_WORKSPACE_FLOOR_CHECK_PATH=/run/floor/floor.md`: that override binds the file read-only at that path and the runner examines it there (`--workspace-floor-check-path`), while the tenant daemon is given the host path. Through that bind the runner sees a symlink's target, so the symlink refusal holds only when the runner examines the host path directly (a runner outside a container); under Compose the root-owned mode 0644 file is what guards it. Size, emptiness, regular-file and mode checks hold through the bind. Without a floor, leave the override and both variables out. The mount follows the file's inode, so to change the floor, replace the file and recreate the workspace containers. The floor only carries the text. On a workhorse image the profile also projects the decline recorder ([`stratum-floor`](../docs/crates/stratum-floor.md)) as Claude Code hooks: a report that begins `DECLINED:` or `FLOOR:` is kept in `/workspace/.stratum-auth/floor` and in the member's own memory, and shown at the member's next prompt. Set `STRATUM_WORKSPACE_AUTH_ROOT` so that directory lies outside the slot a job can mount. The recorder has kept records on a host (alpha.10, alpha.17), and a real decline end to end has not been run. It is projected for Claude Code and Codex, not for Antigravity or OpenCode, and a slim image has no recorder. With rootless Docker, keep the file out of `/etc` and `/run`: the daemon has a private copy of both, made when it started, and cannot mount a file written there afterwards (seen on a host: `bind source path does not exist`).

8. Optional, run on a host against a stand-in model and one self-hosted model with one harness: the model gateway. Install `stratum-gateway` (`cargo build --release -p stratum-gateway`; it links `SQLite` and `aws-lc`, so a static musl build needs a C toolchain for that target) and `deploy/host/stratum-gateway.service`. Write `/etc/stratum/gateway.toml` from `deploy/examples/gateway.example.toml`, with `socket_owner` as for the hub and each route's key in a root-owned 0600 file, and `/etc/stratum/gateway-consent.toml` from `deploy/examples/gateway-consent.example.toml` for any remote route a member has agreed to. Check it with `stratum-gateway check --config /etc/stratum/gateway.toml`, which prints every member's socket, routes and budgets and never a key, then start the unit. Set `STRATUM_WORKSPACE_GATEWAY_DIR` in the tenant env file to the gateway's `socket_dir` and recreate the runner with `deploy/tenant-compose.defaults.yml`. Each workspace then has its own member's socket at `/run/gateway/gateway.sock` and `STRATUM_MODEL_GATEWAY=http://127.0.0.1:8119`; a job has neither. No harness uses it until a profile says so: `deploy/examples/profile.gateway.example.toml` has the features to add, and adding one takes that harness off its direct subscription route.

A running worker keeps its old image until it is recreated. A worker whose bind mounts differ from the runner's current flags (a mount flag changed, or a [project mount](../docs/guides/project-mounts.md) added, removed or changed) is recreated by the member's next attach and never reused. A worker whose project mounts differ from the file is force-removed as the runner starts, before anyone attaches. The start log says which kind it is: a warning names mounts the file no longer grants (or now grants read-only), and an information line names mounts the file now grants that the worker predates, which the member has from their next attach. If the daemon will not remove one, the runner still serves everyone else, logs an error naming it, and refuses that member's workspace until it is gone (`docker rm -f` it). Recreating it ends its tmux sessions and empties its `/tmp` and home, while `/workspace`, `/cache` and project directories stay.

### Adding a skill on a running node

A skill made on the node can be added without a catalogue entry, a store build or a new image. It goes into a second, writable **member store** beside the reviewed one, marked as member-made and unreviewed:

```sh
export STRATUM_SKILLS_MEMBER_STORE=<member store>       # a directory the caller can write; created if absent
stratum-skills add <skill dir> --store <reviewed store>   # --store defaults to /run/skills
stratum-skills remove <name>
```

`add` refuses a directory with no `SKILL.md`, a name the reviewed store already has, a link that leaves the directory and a file over 64 MiB. Requirements come from `requires_tools: ["…"]` and its sibling keys in the `SKILL.md` front matter, or from what the audit finds where a key is absent. A `stratum-skills serve` that was started with the same variable (or `--member-store`) lists the skill within 30 seconds, with `"origin": "member"`, and loads it under a one-line notice that nobody reviewed it. A member skill never replaces a reviewed one, is never pinned into a harness and adds nothing to the egress allowlist.

To give each workspace a member store, as root make one directory per slot under a root of your choosing, each owned by the tenant-mapped 65532 and mode 0700 (`<member-skills-root>/<slot>`, for every slot: the runner does not make them, but `stratum-host.sh add-slots --member-skills-root <root>` does, for the slots it finds or creates, and `check` reports each), add the root to the tenant env file and recreate the runner with `deploy/tenant-compose.defaults.yml`:

```sh
STRATUM_WORKSPACE_MEMBER_SKILLS_ROOT=/var/lib/stratum-skills-member
```

Each workspace container then has its own slot's directory read-write at `/var/lib/stratum-skills-member` and `STRATUM_SKILLS_MEMBER_STORE` set to that path, so `stratum-skills add <skill dir>` in a pane needs nothing else, and the `stratum-skills` MCP server every harness starts reads it. A job container gets neither, and one member's directory is never mounted into another member's workspace. A workspace that was already running gets the mount at its next attach, which recreates it. Leave the variable unset and nothing changes.

Three things to know before turning it on. Nothing limits the store's size: it is member-writable, persistent and bounded only by the filesystem the root is on, so put the root on a filesystem of its own if that matters. A slot's wipe empties it, with the slot's cache and credential directories, so a slot that goes to another member starts with none of the previous member's skills; the directory itself must stay in place. And this has not had a host run: the runner's mount and variable are covered by tests, while a skill added inside a real workspace being found there and surviving a restart is still to be observed. Details, the threat model and the known limits are in [`stratum-skills`](../docs/crates/stratum-skills.md#skills-added-at-run-time) and [`stratum-runner`](../docs/crates/stratum-runner.md#member-skill-store).

### Growing a slot

A slot's filesystem size is recorded in its marker, and the runner refuses a slot whose size changed (it reads that as a different filesystem). To grow one on purpose, as root, with the slot mounted: grow the image file, refresh the loop device and grow the filesystem online (`truncate -s <size> <image>`, `losetup -c <loop>`, `resize2fs <loop>`), then set the marker's `total_bytes` to the new filesystem size and add the same increase to its `usable_bytes`, and apply `limits.workspace_bytes_per_tenant` to match. The filesystem's identity does not change.

## Federation relay

A node that federates through a LAN relay of its own runs `stratum-relay`, a host binary built from `stratum-federation`. It is not in a container and not in the `check` of the images, so install and replace it by hand, and let `stratum-host.sh check` tell you when it is stale.

1. Build it: `cargo build --release --target x86_64-unknown-linux-musl -p stratum-federation --bin stratum-relay`. Install it as `/usr/local/bin/stratum-relay`, the same place as the other host binaries, owned by root, mode 0755 (`install -o root -g root -m 0755`). Confirm with `/usr/local/bin/stratum-relay --version`. On an arm64 host use `aarch64-unknown-linux-musl` in place of `x86_64-unknown-linux-musl`.
2. Make its account and give it the key: `useradd --system --no-create-home --shell /usr/sbin/nologin stratum-relay`; the certificate chain and key in `/etc/stratum/relay/`, the key root-owned with group `stratum-relay`, mode 0640.
3. Write `/etc/stratum/relay.env` from `deploy/examples/relay.example.env`: the listen address (a port of 1024 or above; never a wildcard on a public host), the certificate path and the key path.
4. Install `deploy/host/stratum-relay.service` in `/etc/systemd/system`, run `systemd-analyze verify /etc/systemd/system/stratum-relay.service`, then `systemctl enable --now stratum-relay`. The unit has no capability, restricts the address families to Unix and IP sockets and keeps the filesystem read-only; see [the host README](host/README.md#unit-hardening).
5. On every upgrade, rebuild the relay from the release and replace the binary, then restart the unit. Run `stratum-host.sh check` from the release's copy of the script (with its `RELEASE_VERSION` file) and read item 10.

## Federated telemetry

`systemscape --federation /run/telemetry` (tab 3 of a workspace) shows the hardware of every federated node, and the runner mounts the host's telemetry directory there read-only when `STRATUM_WORKSPACE_TELEMETRY_DIR` is set. `stratum-telemetry` keeps that directory filled, and sends nothing while nobody is looking:

- **Demand.** systemscape 0.6.0 reads `<host>.json` every two seconds while its tmux window is on screen, and not at all otherwise. The daemon watches the directory with inotify, which sees opens made through the workspace's bind mount. A read in the last 60 s means someone is watching.
- **Want.** While someone watches, the daemon sends each peer `STRATUM_TELEMETRY_WANT:<name>:{"v":1,"since":T}` every two minutes, where `T` is the newest recorded slot it holds for that peer.
- **Frames.** A peer whose newest want is under 330 s old sends a `STRATUM_TELEMETRY:` frame (the old timer's format) every 150 s, one per recorded slot, so a day of watching adds under 600 messages to each peer's inbox. Frames stop within about five minutes of the last viewer leaving.
- **Catch-up.** Each host records its own 150 s slots all the time (`systemscape --probe --record`, private to the daemon). A want the peer has not seen before is answered with the slots that opened after `T`, at most two hours of them (what the view draws), packed into `STRATUM_TELEMETRY_HISTORY:` messages of up to 4 KiB, which is about three messages. The receiver merges them by slot into `<peer>.history.jsonl`, and the view fills its empty ridge slots from that file. A view opened after a quiet night therefore shows the last two hours within a minute or so, then live frames every 150 s.
- **Idle cost.** With nobody watching on either side, the only activity is reading the local node's message list once a minute, plus the local probe recording to disk. `--no-record` stops the probe too, but then peers get no catch-up.

Files in the telemetry directory, all written by renaming a dot-named temporary into place: `<host>.json` (its modification time is the time the frame was taken, so a viewer tells an old frame from a live one) and `<host>.history.jsonl` (24 hours kept). File names come from the configured peer name for the verified sender DID, never from message content.

For a **new installation**, run as root. For an existing service, [keep its settings](#updating-an-existing-telemetry-service).

```sh
install -m 0755 stratum-telemetry /usr/local/bin/
install -m 0644 deploy/host/stratum-telemetry.service /etc/systemd/system/
install -m 0644 deploy/examples/telemetry.example.env /etc/stratum/telemetry.env   # then fill it in
systemctl edit stratum-telemetry.service    # [Service] User= and Group= of the operator account (without it the daemon runs as root)
systemctl enable --now stratum-telemetry.service
```

A node with no telemetry mount still runs the daemon, so that its peers' viewers can see it; it only answers wants. The mount is runner-wide, so every workspace on a node that sets it sees host and peer hardware, and a multi-tenant node may prefer to leave it unset.

Update every workspace's systemscape to 0.5.1 before starting the daemon. An older systemscape reads the files whether or not it is on screen, so an open federation tab would keep frames flowing all the time.

### Updating an existing telemetry service

For the System and Activity panels, build the CLI and daemon from the same source checkout. The [egress node upgrade](../docs/evidence/step-5/alpha28-host-run.md#16-december-egress-node) used `d7bc4590`. The published alpha.28 CLI predates these panels; the alpha.29 CLI on crates.io has them.

```sh
cargo build --release --locked -p stratum-node-cli -p stratum-telemetry
```

1. Keep `/etc/stratum/telemetry.env`, the operator key and the systemd drop-in that sets `User=` and `Group=`. Check the CLI path in `STRATUM_BIN`. Leave `TELEMETRY_ACTIVITY_PORT` unset to share hardware only. [Activity counts](../docs/crates/stratum-telemetry.md#activity-counts) require a separate opt-in.
2. Back up both installed binaries. Replace the CLI at `STRATUM_BIN` with `target/release/stratum` and the daemon at `/usr/local/bin/stratum-telemetry` with `target/release/stratum-telemetry`. Stage each file beside its destination, preserve ownership and execute permissions, then rename it into place.
3. Run `systemctl restart stratum-telemetry.service` as root. Check `systemctl status stratum-telemetry.service` and the journal for errors. In `TELEMETRY_DIR` (default `/var/lib/stratum-telemetry`), check for the empty `.activity` marker. With recording enabled, the modification time of `<LOCAL_NAME>.json` should advance. Use `stat` for this check because opening a frame signals viewer demand.

If the telemetry update fails, restore the two saved binaries and restart the service. This leaves the controller and its store unchanged.

## Start order (3b-2)

No `depends_on` in either project: each process waits for what it needs. The order that brings everything up without a refusal:

1. Host preparation (once), as above.
2. Node project: `signer`, then `node` (the first start takes the node DID from the signer), `pod`, `gate`, `proxy`. `up -d` starts them all; the node keeps restarting until the signer answers, the proxy retries `proxy.sock` with backoff, and the gate retries the node's sockets.
3. Tenant project: `runner`, with `STRATUM_NODE_DID` from step 2.
4. Load and approve the job images.

The node keeps running, degraded, while the signer, the proxy or the runner is down, and `/readyz` reports each; an unreachable runner never counts as work stopped.

## Settings added in Step 3a

Two settings, each changing the public configuration hash `/readyz` reports:

| Setting | Default | Meaning |
|---|---|---|
| `limits.pod_bytes_per_tenant` | 10 GiB | The size above which a member's pod is over quota. The node measures each pod about once a minute; once a pod is over, the gate answers every `PUT` to it with 507 until a later measurement finds it below. `GET`, `HEAD` and `DELETE` keep working. 0 means no limit. The limit is soft: writes that land between two measurements can pass it. |
| `membership.removal_grace_days` | 30 | How long a removed member's pod data must be kept before `purge` may delete it, fixed at the moment of removal. 0 is allowed, but the grace is never shorter than 120 seconds. Changing it later does not shorten a grace already given. |

```sh
stratum --key-file ./operator.nsec config apply --set "limits.pod_bytes_per_tenant=<bytes>"
```

## A second project beside the first

A second node on the same host is described by an **instance file**, one per
node, and run through `deploy/host/stratum-instance`. The wrapper refuses to
start either node while the two files share a port, a Compose project, a
bridge, state, slot or workspace directory, a public origin or a tenant user.
[`deploy/host/README.md`](host/README.md#several-nodes-on-one-host-stratum-instance)
has the rules, and
[`deploy/examples/instance.env.example`](examples/instance.env.example)
explains each variable.

The two nodes share the node daemon user and the images. Each node has:

- its own Compose projects, with their own containers, volumes and networks;
- its own pair of loopback ports;
- its own tenant daemon user, and so its own rootless tenant daemon;
- its own `stratum-host.sh` state directory, slot directory and workspace root.

The first node also needs an instance file. Write it from the values it
actually runs with, so that `check` has something to compare against. Writing
the file changes nothing on the running node. A node set up before the
wrapper may use a host-script project that is not its Compose project, or run
its tenant project from another release: `STRATUM_HOST_PROJECT` and
`STRATUM_TENANT_RELEASE_DIR` describe that
([Adopting a node that predates the wrapper](host/README.md#adopting-a-node-that-predates-the-wrapper)).

```sh
sudo install -d -m 0755 /etc/stratum/instances
sudo install -m 0644 <filled-in copy> /etc/stratum/instances/forum.env
sudo deploy/host/stratum-instance check
sudo deploy/host/stratum-instance forum host prepare --dry-run --rootless-extras … --image …
sudo deploy/host/stratum-instance forum host prepare --rootless-extras … --image …
sudo deploy/host/stratum-instance forum host add-slots
sudo deploy/host/stratum-instance forum node up -d
sudo deploy/host/stratum-instance forum node logs node        # the node DID
sudo deploy/host/stratum-instance forum node exec -T node stratum status   # exits 3: not claimed yet
sudo deploy/host/stratum-instance forum tenant up -d
```

To claim the second node, copy the bootstrap token out with `node cp`, not
`node exec … cat`: the node image has no shell tools.
`sudo deploy/host/stratum-instance forum node cp node:/var/lib/stratum/state/bootstrap-token - | tar -xO >./bootstrap-token`
does it in one step, with `umask 077` set first
([Runbook notes for the node image](host/README.md#runbook-notes-for-the-node-image)).
Then run `setup` as in [Claim the node](#claim-the-node), with `--url http://127.0.0.1:7470`.

The wrapper runs Compose as the right user, with an empty environment and
`-p`, `-f` and `--env-file` from the instance file, so a later command needs
none of them: `stratum-instance forum node ps`, `… node restart node`.

- Point the client at the node with `--url http://127.0.0.1:7470` (or
  `STRATUM_URL`).
- Give tenant commands `--connect 127.0.0.1:7471`.
- Route the node's public hostname to `http://127.0.0.1:7471`, and set its
  `node.canonical_origin` to that hostname.

## What a workspace can reach, and how to narrow it

A workspace worker starts with very little, and every extra thing it reaches is a runner flag (or the Compose variable beside it in `tenant-compose.defaults.yml`) that the operator set. The list below is read from the code at the commit of this text: `workspace_mounts` in `crates/stratum-runner/src/profile.rs:588` builds every mount, and the worker's isolation is set at `profile.rs:553-557`. To see what one live workspace actually has, run `findmnt`, `ls -la /run/*/` and `env | cut -d= -f1` inside it.

**Always.** The member's slot at `/workspace` (read-write); private `tmpfs` at `/tmp`, `/run/tmux` and `/home/stratum`; a read-only root; every capability dropped; `no-new-privileges`; and `network_mode: none`, so the worker has only a loopback interface and reaches anything else only through a mounted Unix socket.

**Only when set** (all mounted read-only unless the row says otherwise):

| Flag (variable) | In the workspace | What is reachable, and how to narrow it |
|---|---|---|
| `--workspace-egress-socket` (`STRATUM_WORKSPACE_EGRESS_SOCKET`) | `/run/egress` | The **whole parent directory** of the socket you name is mounted (`profile.rs:598-616`, `socket_dir_mount`), so every socket in it is reachable. Keep `egress.sock` alone in its directory. Through it, the hosts the proxy allows: the built-in allowlist by default, or any public host if the proxy runs with `--allow-any-public-host` (`crates/stratum-egress/src/bin/stratum_egress_proxy.rs:52`), which is wrong for a node with more than one member (D09 amendment of 19 December 2026). |
| `--workspace-memory-dir` (`STRATUM_WORKSPACE_MEMORY_DIR`) | `/run/memory` | The directory `<dir>/<member hex>` is mounted whole (`crates/stratum-runner/src/workspaces.rs:656`, then `socket_dir_mount`). **Any other socket placed in that directory is bridged into that member's workspace with the memory socket**, whatever it serves (a browser, a host shell bridge). Put only `memory.sock` there, and list the directory on the host before attaching a member. |
| `--workspace-gateway-dir` (`STRATUM_WORKSPACE_GATEWAY_DIR`) | `/run/gateway` | The same rule, for `<dir>/<member hex>/gateway.sock` (`workspaces.rs:660`). |
| `--workspace-sidecar-dir` (`STRATUM_WORKSPACE_SIDECAR_DIR`) | `/run/sidecars` | The directory, mounted whole (`profile.rs:625-639`): every relay and `stratum-hub` socket in it, in **every** member's workspace. The hub's servers run with the hub's credentials, so each member can use them. A hub server with an `env_file`, any `env` value or a credential-shaped argument (such as `--api-key=...`) is allowed by D22 only while the node admits one tenant, unless its hub is mounted for one member and declares `scope = "member"`; check with `stratum-host.sh check --hub-config /etc/stratum/hub.toml --max-tenants N` (item 11, [host README](host/README.md#what-each-item-does)). Review the server set with `stratum-hub --list-servers`. |
| `--workspace-bindings-root` (`STRATUM_WORKSPACE_BINDINGS_ROOT`) | `/run/skills`, `/run/member-apps` | One member's own store and pod sockets ([pod applications](../docs/guides/pod-applications.md#per-member-workhorse-stores)). |
| `--workspace-skills-dir`, `--workspace-telemetry-dir`, `--workspace-floor-file` | `/run/skills`, `/run/telemetry`, the floor paths | The node's skill store, the federated telemetry directory and the floor file: data, no sockets of their own unless you put one there. |
| `--workspace-cache-root`, `--workspace-member-skills-root` (`STRATUM_WORKSPACE_CACHE_ROOT`, `..._MEMBER_SKILLS_ROOT`) | `/cache`, the member skill store | `<root>/<slot>`, **read-write**. |
| `--workspace-auth-root` (`STRATUM_WORKSPACE_AUTH_ROOT`) | `/workspace/.stratum-auth` | `<root>/<slot>`, **read-write** (`profile.rs:659`): harness logins and the member's `env` file. See credentials below. |
| `--workspace-gpu` (`STRATUM_WORKSPACE_GPUS`) | the named GPU devices, and the host's driver libraries linked into `~/.stratum-gpu-libs` on `LD_LIBRARY_PATH` by the attach script | Fully qualified Container Device Interface names (`nvidia.com/gpu=0`), given to **every** workspace worker alike and never to a job, sent as one `HostConfig.DeviceRequests` entry with driver `cdi` (`crates/stratum-runner/src/profile.rs:577`, `docker.rs:296`). What a name injects (device nodes, the host's driver libraries bind-mounted into the image's library directory, hooks) is set by the tenant daemon's CDI specification, not by the runner. Nothing else changes: not privileged, no `Devices` path, every capability still dropped, network `none`. It opens a path to the host's GPU kernel driver, which nothing else in the profile narrows, and the GPU is shared with whatever else on the host uses it: use it on single-owner nodes or where every member is trusted with the host. Name devices rather than `nvidia.com/gpu=all`, which also gives any GPU added later. There is no per-member choice ([a GPU in the workspace](../docs/guides/workspace-defaults.md#a-gpu-in-the-workspace)). |
| `--project-mounts-file` | the host path of each checkout | Named host checkouts for one member, **read-only unless an entry says `rw`**, bound private and non-recursive (`crates/stratum-runner/src/projects.rs:159`), added last (`profile.rs:677`). The runner adds no `nosuid` or `nodev` to these binds. A read-write checkout lets workspace code run on the host as whoever next uses it there (git hooks, build scripts; D17 amendment). Grant `rw` only where the member must write, and prefer a separate clone for the host's own use ([project mounts](../docs/guides/project-mounts.md)). |

**Credentials.** There are four places, from the one that keeps a key furthest from a workspace to the nearest:

1. **The model gateway** (`--workspace-gateway-dir`): API keys stay on the host; the workspace holds only its own socket, and each request is metered per member.
2. **A hub server's `env_file` and `env`** (`/etc/stratum/hub.toml`): the file root-owned, `0600`, read by the hub and never by a workspace; but every workspace that mounts the hub's directory can use the server, so D22 applies (above), to `env` values as well.
3. **`stratum app secret set`**: the signer releases a secret to one installation's jobs while they run; a workspace never sees it.
4. **The member's `env` file**, `<auth-root>/<slot>/env` (the worker's `/workspace/.stratum-auth/env`): the attach script sources it into the session's environment and copies each name into the tmux server (`deploy/workspace/stratum-workspace-attach.sh:115-122`, `:342-351`). **Every process in that workspace, every agent included, can read these values and send them out through any egress the workspace has.** Put a value here only if you accept that, and only for that member's own credentials. A credential for a service you run (a mail gateway token, for example) belongs on the operator's side, behind the hub or a private application binding, not here; if one was put here before, remove it, rotate it, and check harness settings in the auth directory for copies.

`docs/capabilities.md` says "credentials never enter a workspace" of the hub: that holds for (1) to (3) and not for (4), which the operator controls.

### Old build output in `/cache/tmp`, an opt-in expiry

On a workhorse image the attach script points `TMPDIR` at `/cache/tmp`, and nothing there expires. On 20 December 2026 one workspace's `/cache/tmp` held 41 GB of build output from several sessions on a filesystem that was 99% full. To see what is using the space, run inside the workspace: `du -xsh /cache/tmp/* 2>/dev/null | sort -h | tail -20`.

**The setting.** `STRATUM_CACHE_TMP_EXPIRE_DAYS=<days>` (a positive whole number, at most 99999) in the member's `env` file (`/workspace/.stratum-auth/env`, above), or in the container's environment. **Unset or empty is today's behaviour exactly:** nothing runs and nothing is logged. A value that is not a positive whole number is logged once and nothing is removed.

**What it does.** At each attach (a workspace has no periodic job to run it from), in the background, one pass at a time and for at most 30 minutes, it removes the direct children of `/cache/tmp` that nothing has touched for that many days: nothing inside was modified or changed, and no file other than a directory was read, within the period. The change time (ctime) counts because a copy keeps old modification and access times (`cp -a`, `rsync -a`, `tar -x`) but not the old change time, so a tree copied in a minute ago is kept. A directory is judged by everything inside it, so one fresh file, or one changed a moment ago, keeps the whole entry; the walk that finds it stops at the first fresh entry and counts a walk cut short by the time budget as fresh, so the ctime check adds no cost beyond that budget. It never follows a symbolic link (a link directly under `/cache/tmp` is skipped, not removed), never leaves the filesystem, and keeps any entry a running process has open or uses as its working directory. It does not see a file that a process has mapped but closed, or a process of another user. Each removal and the total freed are logged to `/workspace/.stratum/cache-tmp-expire.log`. The code is `expire_cache_tmp` in `deploy/workspace/stratum-workspace-attach.sh`, and `deploy/host/tests/cache-tmp-expire-test.sh` tests it. No environment variable chooses the directory or the clock. The directory is always `/cache/tmp`, and the function takes the current time (the script passes `date +%s`) and, optionally, a directory as arguments, which only a test that sources the function from between its `BEGIN`/`END cache-tmp-expire` markers can pass. The member's `env` file is sourced with `set -a`, so what it holds reaches every child the attach starts; the expiry pass is therefore started by `start_cache_tmp_expiry` (between `BEGIN`/`END cache-tmp-launch` markers) with `env -i`, a fixed `PATH` of `/usr/local/bin:/usr/bin:/bin`, `HOME`, `LANG`, `LC_ALL`, and only `STRATUM_CACHE_TMP_EXPIRE_DAYS` and `STRATUM_CACHE_TMP_EXPIRE_BUDGET_SECS` (both validated), so a `STRATUM_CACHE_TMP_DIR`, `PATH` or `BASH_ENV` in the env file reaches neither the directory nor `date`. The `--expire-cache-tmp` branch also fixes `PATH` and unsets `BASH_ENV`, for a pass run by hand. What this does not do: the pass still runs as the member, so a member can delete their own files in `/cache/tmp` by other means, and the member's own `STRATUM_CACHE_TMP_EXPIRE_DAYS` still decides whether and how soon it runs. Earlier builds honoured `STRATUM_CACHE_TMP_EXPIRE_TEST_NOW` (removed on 21 December 2026, ignored) and, until 21 December 2026 (review round 3, finding 11), `STRATUM_CACHE_TMP_DIR`, which a member's env file could point at `/workspace`; it is now ignored.

**Still open, and the owner's to decide:** whether the answer to an unbounded `/cache/tmp` is a size quota on the cache volume or this expiry (or both). This change makes no such choice; it only offers the expiry, off by default. An expiry frees space only after the period, so it does not stop a single busy week from filling a full filesystem; a quota does, at the cost of failed builds when it is reached.

### Git worktrees on mounted repositories

In a workspace, `git worktree list` on a [project-mounted](../docs/guides/project-mounts.md#git-in-the-workspace) repository marks as `prunable` every worktree whose directory is not mounted there, so `git worktree prune` in the workspace deletes the records of worktrees that are alive on the host. Prune on the host only, and lock long-lived host worktrees (`git worktree lock --reason "<why>" <path>`): a locked record survives both `git worktree prune` and `git gc`. The image sets no `gc.worktreePruneExpire`; setting it to `never` would stop `git gc` from pruning but not an explicit prune, so it is not shipped.

## Check what the host can reach

The pod server must not be reachable from the host:

```sh
pod=$(docker compose -f deploy/compose.yml ps -q pod)
docker port "$pod"                     # prints nothing
for ip in $(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$pod"); do
  if curl -s -o /dev/null -m 3 "http://$ip:3000/"; then echo "REACHABLE on $ip"; else echo "not reachable on $ip"; fi
done
```

Every line must say "not reachable". If one says "REACHABLE", stop and report it: the internal network is not isolating the pod server on this Docker version.

The two published ports must be bound to loopback only:

```sh
ss -ltn | grep -E ':(7460|7461|7470|7471|3000)\b'
```

Only `127.0.0.1:7460` and `127.0.0.1:7461` may appear. With a second node ([A second project beside the first](#a-second-project-beside-the-first)), add its pair (for example `7470|7471`) to the pattern; again only the `127.0.0.1:` forms may appear. With Docker's userland proxy turned off, `ss` shows nothing at all, so also try the host's own non-loopback addresses. Every request must fail, from the host and from another machine on the same network:

```sh
for port in 7460 7461 7470 7471; do curl -s -o /dev/null -m 3 "http://<host address>:$port/" && echo "EXPOSED on $port"; done
```

## Suspend, remove and purge a member

Suspension needs no key of the member's and does not touch their pod. It takes effect at the gate within moments:

```sh
stratum --key-file ./operator.nsec member suspend did:nostr:<member> --wait
stratum --key-file ./operator.nsec member show did:nostr:<member>
stratum --key-file ./operator.nsec member resume did:nostr:<member>
```

`--wait` returns once the suspension is `enforced`, which means the gate admits no new request by or to the member. A suspended member's public profile stays readable. **After a controller restart a suspension can read `enforcing` for about 310 seconds on a node with work, although the gate already refuses the member** (seen on one node at alpha.23: a write by the member was refused 403 `suspended_requester` while `member suspend --wait=120` still reported `enforcing`, and `--wait=30` failed with exit 8; [issue #89](https://github.com/DreamLab-AI/stratum/issues/89)). The cause is the pod proxy, not the gate, and the delay is intended: after a restart the controller does not count the proxy's confirmation until 310 seconds after its start, because a proxy the previous controller process replaced may still hold a lease and nothing about it survives the restart. The gate's part is confirmed as soon as the gate polls again. Fixed in alpha.24, not yet run on a host: the delay stays, and the message of `--wait` when it runs out now names what is pending and says the restart window may be why, instead of saying the gate has not confirmed it. Archive and removal wait for the same part. After a restart, give `--wait` more than 310 seconds, or check the member's state again before treating the suspension as failed.

To end a membership, suspend the member, take the node's encrypted archive of their pod (it needs backup recipients, and pauses pod writes while it runs, as a backup does), then remove them:

```sh
stratum --key-file ./operator.nsec member archive did:nostr:<member>
stratum --key-file ./operator.nsec member remove did:nostr:<member>
```

`remove --no-archive` removes without an archive; the waiver is recorded. The archive is written beside the backups in the state volume; copy it off as you would a backup. Removal frees the member's slot and makes their pod unreachable at once, but keeps the data on disk. Other members' ACLs that name the key are not changed.

The data is deleted only by `purge`, once the grace has passed, with the whole node stopped. Tenants see an outage for as long as it takes.

```sh
docker compose -f deploy/compose.yml stop
STRATUM_PURGE_MEMBER=did:nostr:<member> \
  docker compose -f deploy/compose.yml --profile purge run --rm -T purge
docker compose -f deploy/compose.yml up -d
```

Purge prints the archive reference or the waiver first, then every name it deletes. It refuses while the node holds the state lock, for a member who is not removed or cancelled, and before the grace has passed. The grace is never shorter than 120 seconds: with `membership.removal_grace_days` at 0 a purge still waits until two minutes after the removal, and `stratumd purge` before then is refused with the message that purge is not allowed before the stored time. If it is interrupted, run it again: it finishes the job. It deletes the live copy only; backups and archives still hold the data until you delete them.

A key whose data has been purged can be invited again, and joins with an empty pod. If the member had a workspace slot it must be wiped first: see [Wiping a workspace](#wiping-a-workspace).

## Back up

Backups encrypt the store snapshot, the configuration and the pod archive to `backup.age_recipients`, and the version 2 keystore, inside `stratum-signer`, to the signer's own post-quantum `age` recipients (`age` 1.3 or later). Configure both before running `backup`. The example below uses one identity for both lists:

```sh
age-keygen -pq -o age-identity.txt
RECIPIENT=$(age-keygen -y age-identity.txt)
docker compose -f deploy/compose.yml --profile signer-recipients run --rm signer-recipients \
  recipients --keys /keys set "$RECIPIENT"
stratum --key-file ./operator.nsec config apply \
  --set "backup.age_recipients=$RECIPIENT"
stratum --key-file ./operator.nsec backup
```

Run the backup with all four services up. The node verifies signer-vs-store application-key consistency, pauses pod writes at the gate, waits for it to drain, exports the encrypted keystore from `stratum-signer`, and archives the pod data with the store. Without a gate the backup fails with `gate_unavailable` and writes nothing.

Backups are written inside the state volume, and each one stays there until you delete it (with `stratum backup delete`, below), including one you took only to test a restore. Copy each one off it, and keep `age-identity.txt` somewhere other than this host:

```sh
docker cp "$(docker compose -f deploy/compose.yml ps -q node)":/var/lib/stratum/backups - | tar -tf - | grep -E '^backups/[^/]+/$'
docker compose -f deploy/compose.yml cp node:/var/lib/stratum/backups/<backup directory> ./<backup directory>
```

To see what the node holds without reading its volume, run `stratum backup list` ([below](#list-and-delete-backups)). The first command above streams every backup through `tar` just to print the directory names; if you can read the state volume's data directory on the host, listing its `backups/` directory is cheaper, and the host run in [the restore record](../docs/evidence/step-5/alpha19-restore-host-run.md) listed it that way.

### List and delete backups

The node lists the backups it holds and deletes one on the administrator's signed request:

```sh
stratum --key-file ./operator.nsec backup list
stratum --key-file ./operator.nsec backup delete backup-1764720000-0123abcd     # asks first; -y skips it
```

`backup list` prints one line per backup, newest first: the name, the creation time (Unix seconds), the format, the audit checkpoint, the size in bytes (`unreadable` for a tree the node could not read in full, such as one nested very deeply; a file with two hard links counts twice) and whether its signed manifest verifies for this node. A line that says `manifest=DOES NOT VERIFY` is a backup whose manifest is missing, altered or signed by another key; `stratumd restore` will refuse it. The list does not check the other files' hashes (a pod archive can be very large); `stratumd restore` does. It shows no key and no recipient.

`backup delete` is permanent, and it is yours alone to take back: a copy kept off the node, which the section above asks you to make, is the only other copy. The node writes one `backup.deleted` audit record naming the backup and its checkpoint. Send the same `--operation-id` again after a lost answer and you get the stored answer; nothing more is deleted. The name must be one `backup list` printed (`backup-<time>-<8 hex>`); anything else is refused before the node looks at its disk, and a backup directory that is a link, or a file, is refused rather than followed. A delete while a backup or an archive is running on a node with pods is refused with a conflict: try again when it has finished (a node without pods makes the delete wait for the backup). A node held after a restore lists and deletes as usual.

If a delete is cut short, the backup is renamed `.deleting-<name>` and no longer listed. Send `backup delete <name>` again (with the same `--operation-id` if you have it; a new one works too) and it finishes, and records the deletion once: a backup is never recorded as deleted twice. A deletion that fails for a reason other than a crash (the record could not be written) puts the backup back and leaves it listed. At start the node tidies up after a crash too: a `.deleting-` directory whose deletion is recorded is removed, one nothing recorded is put back as a backup so it never stays out of sight, and any stale `.staging-` directory from an interrupted backup is removed. Two deletes of one name at once are refused with a conflict. A backup and a `.deleting-` directory of the same name together (only a copy put back by hand can make that) are refused with a message that says to remove the `.deleting-` directory from the host. Things to know: the node does not step into a directory on another device inside a backup, so a mount there stops the removal with an error; the listing and the removal are not bounded in the number of entries and run while the node serves; and an operator restore that reads a backup while it is deleted fails.

### Back up the members' memory databases

`stratum backup` does not read the memory Postgres. A member's memory database is the node's to back up (decision Q1 in [the Step 5 contract](../docs/expectations/step-5.md#decision-record)); the RVF export stays the member's own copy, taken by the member. The node's copy is one encrypted `pg_dump` per member database, made by `deploy/stratum-memory-backup.sh`:

```sh
# The same recipients as backup.age_recipients, one per line, in a file.
age-keygen -y age-identity.txt > recipients.txt
PG=<the memory Postgres container's name, from `docker ps`, as for provisioning>
mkdir -m 0700 ./<backup directory>.memory
deploy/stratum-memory-backup.sh dump "$PG" ./recipients.txt ./<backup directory>.memory | tee ./<backup directory>.memory/dump.log
```

It writes `memory-stratum_t_<16 hex>.dump.age` for each member database, mode 0600, and prints one line per database with a row count taken after the dump. Keep the directory beside the node backup it belongs with (a sibling of the backup directory, not inside it: the restore input takes a backup directory as it is) and copy both off the host together. `dump.log` holds counts and names only.

- **Which role, and why it can read every database.** Every command runs inside the memory container as `stratum_admin`, the container's `POSTGRES_USER` and so a superuser, over the container's local Unix socket. That is the arrangement `deploy/stratum-memory-provision.sh` already uses, and a superuser reads each member's database. A member's own role could dump only its own database and would need its password, so the procedure does not use member roles. No password is read, passed or exported anywhere; the script gives `psql`, `pg_dump` and `pg_restore` the flag `-w` (never prompt), so a server that did ask for one makes the command fail instead of waiting. Whether the pinned image trusts its local socket is not checked here; provisioning already depends on it. The container name is read from `docker ps` and not from `docker compose ps`, because Compose interpolates `STRATUM_MEMORY_ADMIN_PASSWORD` for every subcommand and this guide does not say which project name the file is started under.
- **No plaintext on disk.** `pg_dump --format=custom` writes to standard output inside the container and the stream goes straight into `age --encrypt --recipients-file`. The recipients are read from a file, so no key is an argument. The encrypted file is written as `<name>.partial` under `umask 077` and renamed only when the whole pipeline succeeded; a failed dump leaves no file. `docker exec` is run without `-t`, which would corrupt the binary stream.
- **Where a secret could still be seen.** Two arrangements. (1) Provisioning sends `CREATE ROLE ... PASSWORD '<value>'` and `ALTER ROLE ... PASSWORD '<value>'` as SQL, inside a `DO` block. **Closed by the script itself for the server log, the statistics views and `psql`'s own output (issue #110):** in the same `psql` session, before any line that carries a password, it sets `log_statement = 'none'`, `log_min_error_statement = 'panic'`, `log_min_duration_statement = -1`, `log_min_duration_sample = -1`, `log_error_verbosity = 'terse'`, `log_transaction_sample_rate = 0`, `pg_stat_statements.track = 'none'` and `track_activities = off`, and tells `psql` `ECHO none`, `VERBOSITY terse` and `SHOW_CONTEXT never` (so a failed `EXECUTE` does not print its statement in the CONTEXT line on the caller's terminal or journal); `psql` runs with `-X`. A refused `SET` ends the session before the password line is sent to the server (`ON_ERROR_STOP`). Checked on the PostgreSQL 17 pages: [logging](https://www.postgresql.org/docs/17/runtime-config-logging.html) (`log_statement`, `log_min_error_statement` where `PANIC` turns failing-statement logging off, `log_min_duration_statement`, `log_min_duration_sample`, `log_error_verbosity`, `log_transaction_sample_rate`; each superuser-settable), [statistics](https://www.postgresql.org/docs/17/runtime-config-statistics.html) (`track_activities`, which keeps the running statement out of `pg_stat_activity`), [pg_stat_statements](https://www.postgresql.org/docs/17/pgstatstatements.html) (`track`, superuser-settable; a two-part name is accepted as a placeholder when the module is not loaded, per [custom options](https://www.postgresql.org/docs/17/runtime-config-custom.html), so the `SET` does not fail on an image without it; the upstream Dockerfile at `v2.0.5` has no `shared_preload_libraries`) and [psql](https://www.postgresql.org/docs/17/app-psql.html) (`ECHO`, `VERBOSITY`, `SHOW_CONTEXT`). `log_parameter_max_length` does not apply: `psql` sends the statement as plain text, with no bind parameters. `auto_explain` hooks query execution and logs plans, not role or `DO` statements, and is not changed. What remains: a server that forbids one of those `SET`s makes provisioning fail instead of logging; the plaintext password is still SQL text, as the longer-term fix is a client-side hashed verifier (`psql`'s `\password` needs a terminal), which is not done here. The change is tested with a fake `docker` (the lines and their order, and that a refused `SET` sends no password line only because of `ON_ERROR_STOP`). **Not run on a host:** read `docker logs` of the memory container after a provisioning run and treat any line with a password in it as a leak (FR21). (2) `POSTGRES_PASSWORD` is in the memory container's environment for as long as it runs, so `docker inspect` shows it. The backup and restore commands add neither: no password is read, passed or exported by the script.
- **Dumps do not stop the node.** `pg_dump` takes a consistent snapshot of one database without blocking readers or writers. The databases are dumped one after another, each at its own time.

Commands used, and the pages they were checked against. The image `ruvnet/ruvector-postgres:2.0.5`, pinned by digest in `deploy/compose.memory.yml`, is built by its upstream Dockerfile at tag `v2.0.5` for PostgreSQL 17 by default, so the PostgreSQL 17 pages are linked (the flags were also read on the 16 pages). Read the running server's own version with `docker exec "$PG" pg_dump --version` before the first run:

| Command and flags | Checked against |
|---|---|
| `pg_dump -U stratum_admin -w --format=custom --dbname=<db>` (custom format, standard output when no `--file`; `--username`, `--no-password`) | [pg_dump](https://www.postgresql.org/docs/17/app-pgdump.html) |
| `psql -U stratum_admin -w -d <db> -v ON_ERROR_STOP=1 -tAc <sql>` (the listing and the row count) | [psql](https://www.postgresql.org/docs/17/app-psql.html) (`-w`, `-t`, `-A`, `-c`, `ON_ERROR_STOP`) |
| `age --encrypt --recipients-file <file>`, output by redirection | [age(1)](https://github.com/FiloSottile/age/blob/main/doc/age.1.ronn), `-R`, `-o`, `-d`, `-i`; post-quantum recipients need `age` 1.3 or later ([README](https://github.com/FiloSottile/age#post-quantum-keys)) |

**Run on a host in part.** The script and its tests (`deploy/host/tests/stratum-memory-backup-test.sh`, run by CI with a fake `docker` and a fake `age`) check the order of the steps, the modes, the refusals and that no key, password or plaintext reaches an argument or a file. On 14 December 2026 the dump was run against a throwaway Postgres 17 (encrypted dumps, no plaintext, an `hnsw` index included), and **`restore` as released in alpha.25 failed on every fresh volume** ([issue #115](https://github.com/DreamLab-AI/stratum/issues/115)). With the fix of [PR #116](https://github.com/DreamLab-AI/stratum/pull/116), which is not in the alpha.25 tag, two members restored with 5 and 3 rows, the extension and the `hnsw` index back, and the same similarity result ([record](../docs/evidence/step-5/alpha25-host-run.md#alpha25-memory)). Not run: a federated read under a restored grant, and anything against a member's real database. Read [what a memory dump covers](#what-a-memory-dump-covers-and-what-it-leaves-out) before relying on it.

## Restore

Restore is offline. The `restore` service runs `stratumd restore` once with no network, writing into the `state`, `keys` and `pods` volumes. All three must be fresh (empty), and `node`, `signer`, `gate` and `pod` must be stopped. The service reads its input from a host directory with this layout:

```
restore-input/
  backup/           one backup directory, as copied off the volume
  identity          the age identity (AGE-SECRET-KEY-PQ-1…) of a backup recipient
                    (backup.age_recipients), mode 0600
  signer-identity   the age identity of one of the signer's export recipients
                    (set with signer-recipients), mode 0600
```

`identity` opens the store, the configuration and the pod archive; `signer-identity` opens the keystore export. Both are required. If one key is in both recipient lists, copy the same file to both names. All three must be readable by UID 65532, and the identities must have no group or other permission bits.

```sh
# 1. Stop everything and remove the three volumes being replaced. Copy every
#    backup off the state volume first: removing it removes them.
#    The volumes are those of the project you restore INTO, named
#    <project>_state, <project>_keys and <project>_pods; the default project
#    is `stratum`. Restoring into a separate project? Skip this step: run
#    against a live node's volumes it deletes them.
docker compose -f deploy/compose.yml down
docker volume rm stratum_state stratum_keys stratum_pods

# 2. Prepare the input.
mkdir -m 0700 restore-input
cp -R ./<backup directory> restore-input/backup
install -m 0600 age-identity.txt restore-input/identity
install -m 0600 age-identity.txt restore-input/signer-identity   # the signer's identity, if it differs
sudo chown -R 65532:65532 restore-input
#    Under rootless Docker, UID 65532 in the container is not the host's
#    65532; hand the directory over from inside a container instead (build
#    restore-input as the user that runs the daemon, since the chown can only
#    act on files that user owns; that follows from the user-namespace rules
#    and was observed only in this form):
#      docker run --rm -v "$PWD/restore-input":/x alpine:3 chown -R 65532:65532 /x

# 3. Restore offline, then start the signer alone so verify-restore can
#    challenge the node key and every restored application key.
export STRATUM_RESTORE_INPUT="$PWD/restore-input"
STRATUM_RESTORE_NODE_DID=did:nostr:<node> \
  docker compose -f deploy/compose.yml --profile restore run --rm -T restore
docker compose -f deploy/compose.yml up -d signer
docker compose -f deploy/compose.yml run --rm -T \
  -v "$STRATUM_RESTORE_INPUT:/restore:ro" node \
  verify-restore --state-dir /var/lib/stratum/state \
  --signer-admin-socket /run/signer-admin/signer-admin.sock \
  --backup /restore/backup \
  --pod-data-dir /var/lib/stratum-pods --expect-node-did did:nostr:<node>

# 4. Start the node and the pod server, but not yet the gate.
docker compose -f deploy/compose.yml up -d node pod

# 4a. Set the signer's backup recipients again. The restore leaves them out,
#     so without this the first backup is refused (exit 19). Use the
#     recipient(s) you used before (RECIPIENT here is an `age` recipient).
docker compose -f deploy/compose.yml --profile signer-recipients run --rm signer-recipients \
  recipients --keys /keys set "$RECIPIENT"

# 5. Re-apply every suspension and removal made since the backup (see below),
#    then start the gate and the proxy, and remove the input. Without the
#    proxy the node reports itself degraded.
docker compose -f deploy/compose.yml up -d gate proxy
sudo rm -rf restore-input
#    (rootless: docker run --rm -v "$PWD":/w alpine:3 rm -rf /w/restore-input)
```

**The restore hold.** A restored node is *held* until the administrator releases it. `/readyz` reports `restored: true` and `stratum status` prints `restore hold: ON`, saying that federation and memory answers are held. While held, the node:

- opens no relay connection of any kind: it publishes nothing and subscribes to no peer's relay;
- drops an inbound gift wrap before its signer is asked to open it, and writes no inbox, deduplication or audit row for it (a peer's relay keeps what it was sent, up to its 4,096 events, and replays it when the node subscribes after the release; a wrap older than six days is refused then);
- queues no federated message, answers no federated memory request and sends no memory request of its own (403).

The hold exists because a restored node has the original's identity. Two running nodes with one identity both read the same wraps and both send as the same sender; a peer cannot tell them apart. **Stop the original, and be sure it is stopped, before you release.** The node cannot see another node using its identity: neither the signer nor the relay shows who else holds a subscription (a gift wrap's outer key is a fresh one each time), so the release does not check, and no command can. That is your decision, and the release records that you made it (`node.restore_released`, signed by the administrator).

The hold survives a restart. **A configuration apply does not end it.** (Before `0.1.0-alpha.25` any apply did, so a routine change during recovery could re-arm federation unannounced.) **The release is refused (409) until `verify-restore` has passed for this restore.** A pass is recorded in the restored store, bound to that one restore: a pass from an earlier restore, or for the same backup restored elsewhere, does not count, and a run that fails records nothing. Known limit: the pass is part of the state directory, so a copy of a verified state directory carries it. `verify-restore` must be given the backup this node was restored from, so keep `restore-input/backup` until it has passed. It prints `recorded <n>: the restore hold can now be released`. Release the node when the original is gone:

```sh
stratum --key-file ./operator.nsec status                       # restore hold: ON
stratum --key-file ./operator.nsec federation release-hold      # asks first; -y skips it
```

The release is one signed request with an operation ID (`--operation-id` to retry safely: a resend returns the stored answer and writes nothing). A node that is not held answers 409. The subscriptions start within two seconds (usually at once), and delivery of any queued outbound message resumes, both only if `federation.egress_enabled` is on. Messages queued before the backup that had not been delivered are sent then; a peer that already received one drops it as a duplicate while its inbox still holds the row (retention is longer than the six-day window in which a wrap is accepted). A restore recorded before `0.1.0-alpha.25` is held by the same rule; its hold used to end with the next configuration apply as well, and an apply made by such a build still counts.

What this cannot stop: the operator has root and the database (D12). Someone who rewrites the audit chain, or starts an older `stratumd` on the volume, can end a hold without a verification.

Every restored application key that was not already destroyed is installed disabled with reason `restore` (a destroyed key stays destroyed and keeps the reason it had) and is omitted from the gate's `app_keys` until resumed. `verify-restore` challenges the node key and every application key and prints each installation with its owner, state and disable reasons.

Once the gate is up, each member resumes their own installations: `stratum app resume <installation>`, signed with the member's key through the gate. The installation's owner must sign it, so the operator cannot do it for them (the controller checks the owner), and the owner must be an `active` member: someone suspended again in step 5 cannot resume until the suspension is lifted. It removes only the `restore` reason from the key of an `active` installation, so a key with another reason still on it stays disabled; an installation still `pending_consent` is refused with exit 14 (`conflict`). A calendar schedule starts again from the moment of the resume, and nothing earlier runs.

On a new host, or in a new project, the `secrets` volume is empty. An in-place restore keeps it, because step 1 does not remove it. When the restored node runs, it looks at each recorded secret of a **live** installation (state `pending_consent` or `active`). If the signer no longer holds one, the node marks it `missing` and writes `secret.lost`, and the member sets that value again (see [Secrets](#secrets-slice-2)). It does not look at the secrets of installations that are over (withdrawn, key destroyed): their rows stay `set` in the store. The `missing` marking of a live installation's secret was seen at alpha.18 on a scratch-project restore (SJ72) and was **not** seen in the alpha.19 run, whose recorded secrets all belonged to withdrawn installations.

A restore brings back the membership exactly as the backup held it. `restore` and `verify-restore` print it, one `member <did> <state> generation <n>` line per member. A member suspended, removed or purged after the backup was taken is back as they were then. Before the gate starts, while nobody can reach a pod, compare that list with the suspensions and removals made since the backup, and re-apply each one:

```sh
stratum --key-file ./operator.nsec member suspend did:nostr:<member>
stratum --key-file ./operator.nsec member remove did:nostr:<member> --no-archive
```

Without the gate the suspension stays `enforcing`; that is expected, and it becomes `enforced` once the gate has started. Remove with `--no-archive`: an archive cannot be taken until the gate is running, and the archive taken before the disaster, if you copied it off, is still the copy of record. A member whose data was purged has it back from the backup, so remove them again and purge again once the new grace has passed.

`STRATUM_RESTORE_INPUT` must be an absolute path; a relative one is resolved from `deploy/`. Under rootless Docker, UID 65532 inside the containers is a subordinate UID on the host. Run the `chown` (and the final `rm`) inside Docker's user namespace instead of with `sudo`, for example `nsenter -U --preserve-credentials -t "$(cat "$XDG_RUNTIME_DIR/docker.pid")" chown -R 65532:65532 restore-input`.

The `run`, `control` and `pods` volumes do not need to be restored:

- `run` holds only sockets.
- The pod admin key in `control` is never backed up. The node keeps the one there, or makes a new one if the volume is new.
- `pods` is restored from the backup's pod archive. A Step 1 backup has no pod archive and restores with the same command, leaving the pod data empty.

To restore into a separate project instead (for example, to test a backup without touching the running one), add `-p <name>` to every command and skip step 1. Also:

- Use a scratch env file, as every command here needs `--env-file` (see [Start](#start)), and name bridge directories and published ports in it that differ from the live node's.
- `docker compose run node verify-restore` attaches a one-off node container to the node's networks (`node-pod` and `node-edge`). The host run made the outward networks internal with an overlay file, so that container could not reach out.
- Start only the signer in the scratch project. Do not start its node beside the live one: it has the same identity.

The restore, `verify-restore` and an offline comparison of the restored store and pods with a live node were run this way on one host at `0.1.0-alpha.19`. A later run started the restored node, the pod server, the gate and the proxy in a separate project with no route out, and read its members and application keys, and, through its gate, one resume and one member's pod file ([record](../docs/evidence/step-5/alpha19-restore-host-run.md)). That run did not show the tenant side (workspace slots, the runner, a job running), federation as the restored identity, or a restore into the live node's own volumes, and it did not try the `sudo chown` form or the `nsenter` form above. Each of its backups was left in the live node's `backups/` directory; `stratum backup delete` (see [List and delete backups](#list-and-delete-backups)) removes one.

### Restore the members' memory databases

Do this on a fresh memory volume, after the node restore and before any member's `stratum-memory` server starts and before you release the hold (a held node answers no federated memory request anyway). The node restore prints one `member did:nostr:<64 hex> <state> generation <n>` line per member; the 64 hex characters are the `<owner hex>` below, and the first 16 of them are the number in a dump's file name. `age-identity.txt` is the identity of a `backup.age_recipients` recipient, mode 0600.

```sh
# 1. A fresh memory Postgres. STRATUM_MEMORY_ADMIN_PASSWORD comes from your env file
#    (--env-file), never from the command line. Wait until it is healthy.
docker compose -f deploy/compose.memory.yml --env-file <your env file> up -d
PG=<the new container's name, from `docker ps`>
docker inspect --format '{{.State.Health.Status}}' "$PG"     # healthy

# 2. For each member: provision (role, database, isolation, extension, password file),
#    then load the dump in one transaction. Repeat for every dump file you kept.
deploy/stratum-memory-backup.sh restore "$PG" ./age-identity.txt <secrets dir> <owner hex> \
  ./<backup directory>.memory/memory-stratum_t_<16 hex>.dump.age

# 3. The check: a row count per member, no values. Compare it with rows_after_dump in dump.log.
deploy/stratum-memory-backup.sh count "$PG" <owner hex>
```

- **The password files.** `<secrets dir>` is the directory that holds each member's `<owner hex>.pgpass`. The name is historical: the file is not in libpq's `.pgpass` format. It holds the bare password and is read by `stratum-memory --pg-password-file`. If you restored your host's copies of those files, provisioning reuses each one and sets the new role's password to it, so the member's memory server needs no change. If a file is gone, provisioning makes a new one (mode 0600) and the new role takes that password; the member's `stratum-memory` must be pointed at it and restarted. The password never appears on a command line: provisioning passes it to `psql` on standard input.
- **The identity.** `age` reads it from the file named with `--identity`. The script refuses a file with any group or other permission, and the identity is never an argument value or in the environment.
- **What the restore does.** First `age --decrypt` once to nowhere, so a truncated file or a wrong identity is refused before anything is loaded (`age` releases data in authenticated chunks and notices a cut-off file only at its end). Then `pg_restore --dbname=<db> --single-transaction`, reading the decrypted stream on standard input. Ownership comes back as dumped, which is why provisioning runs first: the member's role must exist to own its table. The archive's `CREATE EXTENSION` is written `IF NOT EXISTS` (`pg_dump.c`, `dumpExtension`), so the extension provisioning made stays. A failure rolls the whole database back, so it is left as provisioned. `--jobs` is not used: `pg_restore` reads a pipe only with one job. The script refuses a database that already has a `memory_entries` table, which a member's memory server creates at its first start, so start no member server before the restore and never restore over one.
- **If the restore reports an error naming `ruvector`.** On a throwaway Postgres 17 the extension and its `hnsw` index loaded cleanly from a dump (with the fix of PR #116), but no real member's database was restored. The restore is rolled back; keep the output and report it, because the fix belongs in the script.

Commands used, and the pages they were checked against:

| Command and flags | Checked against |
|---|---|
| `pg_restore -U stratum_admin -w --dbname=<db> --single-transaction`, archive on standard input | [pg_restore](https://www.postgresql.org/docs/17/app-pgrestore.html) (`-1`, which implies `--exit-on-error`; `-j` needing a regular file, not a pipe) |
| `age --decrypt --identity <file> <dump file>` | [age(1)](https://github.com/FiloSottile/age/blob/main/doc/age.1.ronn) |
| provisioning (`CREATE ROLE`, `CREATE DATABASE`, `REVOKE ALL ... FROM PUBLIC`, `CREATE EXTENSION`) | `deploy/stratum-memory-provision.sh`, unchanged |

**Run on a host in part.** With the fix of PR #116 (not in the alpha.25 tag; the script as released fails here, [issue #115](https://github.com/DreamLab-AI/stratum/issues/115)), the restore, the extension step and the row counts were run against a throwaway Postgres 17 ([record](../docs/evidence/step-5/alpha25-host-run.md#alpha25-memory)). FR13's host check (a federated read under a restored grant returns a restored entry after the release) has **not** been run. If the released script's restore exits 1 with "could not read", use the by-hand route: provision, decrypt once to nowhere, then pipe the decrypted dump to `pg_restore --single-transaction`.

### What a memory dump covers, and what it leaves out

- **Covered.** Each member's database `stratum_t_<16 hex>`: the `memory_entries` rows (namespace, key, value, tags, timestamps) and the table's definition.
- **Embeddings and indexes.** In the node's own `stratum` layout the table has no vector column, so there is nothing to embed. If a member's database carries the `agentbox` layout (a vector column, `ruvector(384)`), the embedding values are table data and are in the dump; the dump holds an index's definition, not its pages, so `pg_restore` rebuilds each index after loading the rows. On a throwaway Postgres 17 the `hnsw` index rebuilt and gave the same top-3 similarity result through a dump and a restore (with the fix of PR #116); a real member's database was not tested.
- **Not covered: the shared `agentbox` schema.** A corpus another server governs is read-only here (decision D16, [`stratum-memory`](../docs/crates/stratum-memory.md)) and is not the node's to restore. The script finds only databases named `stratum_t_` and 16 hex digits, so a shared database is never dumped or restored by it.
- **Not covered: roles and grants.** `pg_dump` takes no roles. Provisioning re-creates each role. A memory grant lives in the node's store and comes back with the node backup, not with this dump.
- **Not atomic with the node backup.** The node backup and each memory dump are separate snapshots taken at separate moments. A restored grant can therefore name a namespace whose entries are newer than the backup (a member wrote after the grant was recorded, or after the node backup but before the dump) or older (a member wrote after the dump). A read under the grant returns what the restored database holds, not what the grant's author saw. For the closest pair, take the dump straight after `stratum backup` while members are idle; the row count printed after the dump can differ from the dump itself by a write made in between.
- **Postgres version.** A custom-format archive loads into the same or a newer major version, and `pg_restore` must be at least as new as `pg_dump`. Both run from the one pinned image, so the pairing holds while the pin does.

### Host files a full restore needs that no backup holds

A node backup holds the store, the configuration, the pod archive and the keystore. Everything the node's host needs around them is outside it. A restore onto a new host starts from this table; copy each file off the host in advance, by your own means, and keep the secret ones where only you can read them. Paths are the defaults the repository names. Where it names none, the entry says "set by the operator", and the file is wherever you put it.

| File | Default location | Secret | If it is missing after a restore |
|---|---|---|---|
| Host units | `/etc/systemd/system/` (`stratum-relay.service`, `stratum-hub.service`, `stratum-gateway.service`, `stratum-sidecar-relay.service`, `stratum-telemetry.service`, `stratum-egress-proxy@.service`, from `deploy/host/`) | no | The service does not exist. Install the units of the release you run; never an older copy, because the hardening differs between releases. |
| Host preparation state file | `<state dir>/stratum-host.state`, the directory set by the operator (`--state-dir`) | no | `stratum-host.sh undo` cannot reverse what it did on the old host. A new host needs `prepare` run again; see [the state file](host/README.md#the-state-file). |
| Environment files read by units | `/etc/stratum/relay.env`, `/etc/stratum/telemetry.env`, optional `/etc/stratum/egress-<instance>.env` and its allowlist `/etc/stratum/egress-<instance>.allow` | no (paths, addresses and public DIDs; the examples say so) | `stratum-relay.service` and `stratum-telemetry.service` read theirs without the optional `-` and do not start. The egress proxy ignores a missing file and keeps its built-in allowlist. |
| Node, tenant and host env files | set by the operator; examples `deploy/examples/node.env.example`, `tenant.env.example`, `host.env.example` | no (paths, ports and users) | `docker compose` refuses the project: the bridge directories are required variables (`:?` in `compose.yml`). |
| Per-instance files | `/etc/stratum/instances/<instance>.env` | no (`stratum-instance` refuses a key that looks like a secret) | `stratum-instance <instance> ...` cannot find the node. |
| Memory database administrator password | `STRATUM_MEMORY_ADMIN_PASSWORD`, set by the operator (required by `deploy/compose.memory.yml`) | **yes** | A fresh memory volume cannot be made. Any value works for a fresh volume, because the restore does not use it. |
| Per-member memory password files | `<owner hex>.pgpass` in the secrets directory set by the operator (the third argument of `deploy/stratum-memory-provision.sh`), mode 0600 | **yes** | Provisioning makes a new one and resets the role's password to it; the member's memory server must be pointed at it and restarted. See [Restore the members' memory databases](#restore-the-members-memory-databases). |
| Model gateway configuration | `/etc/stratum/gateway.toml` (the default of `stratum-gateway serve --config`) and `/etc/stratum/gateway-consent.toml` | no (it names key files, never a key) | Without `gateway.toml` the gateway does not start (the unit's `check` fails). Without the consent file every remote route is refused (`consent_unavailable`, 503). |
| Provider key files | the path in each route's `key_file`; the example is `/etc/stratum/gateway/provider.key` | **yes** | The configuration is invalid and the gateway does not start: a `key_file` that cannot be read is a configuration error (`stratum-gateway check` says which route), and the unit runs `check` first. |
| Gateway usage database | `<state_dir>/usage.sqlite`, mode 0600 (the unit's `state_dir` is `/var/lib/stratum-gateway-state`) | no (names and counters) | The gateway makes a new one and counts from zero, so a budget used before the restore is forgotten. |
| Hub configuration | `/etc/stratum/hub.toml`, and each `env_file` it names (the example is `/etc/stratum/hub/web-researcher.env`) | the env files **yes**; `hub.toml` no | The hub does not start: the unit reads `hub.toml`, and a missing `env_file` fails the configuration check and every start (`stratum-hub --check --config /etc/stratum/hub.toml` says which). |
| Sidecars file | `/etc/stratum/sidecars.toml` | no | `stratum-sidecar-relay` does not start (it reads the file at start); no workspace reaches a sidecar. |
| Floor instruction file | set by the operator (`STRATUM_WORKSPACE_FLOOR_FILE`; the example is `/etc/stratum/floor.md`, from `deploy/examples/floor.example.md`) | no | The runner has no floor file to mount; see [the tenant env example](examples/tenant.env.example). |
| Project mounts file | set by the operator (`STRATUM_PROJECT_MOUNTS_FILE`; the guide's example is `/srv/stratum/project-mounts.toml`) | no | The runner refuses to start when it is told to read it ([project mounts](../docs/guides/project-mounts.md)). |
| Relay TLS certificate and key, relay env | `/etc/stratum/relay/cert.pem`, `/etc/stratum/relay/key.pem` (the key is secret), `/etc/stratum/relay.env` | the key **yes**; the certificate no | The relay does not start. A new key needs a certificate the peers accept; that is the peers' trust to renew, not covered here. |
| Federation CA file | set by the operator (`STRATUM_FEDERATION_CA_FILE`; keep it under `/var/lib`, not `/etc` or `/run`) | no | With the federation overlay (`deploy/compose.federation.yml`) the node does not start: the bind source must exist (`create_host_path: false`). Without the overlay the node is started with no federation CA file. |
| The signer's `age` identity, and the backup identity | the operator's own files (the examples call it `age-identity.txt`), kept off the host | **yes** | The backup cannot be opened. A restore needs both the backup identity and the signer identity ([Restore](#restore)); losing them loses the backup. |
| Operator key file | the operator's own file (the examples call it `operator.nsec`) | **yes** | The administrator cannot sign: no configuration change, no `member suspend`, and no release of the restore hold. |

Files baked into the workspace images (`/etc/stratum/sessions.toml`, `profile.toml`, `mcp.json`, `tmux.conf`, `toolchain.env`, `meta-tools.toml`) come back with the image you build from the release, not from a backup; they are not host files.

### What a restore leaves out on purpose

No file above is made again by the restore. These five parts of a node are left out of a backup by design, and a restored node deals with each as the linked text says:

- **Workspace slots.** Workspaces are scratch storage and are not backed up. A restored node keeps a slot whose marker matches the restored assignment and quarantines any other, which is never mounted until wiped. See [A quarantined slot](#a-quarantined-slot).
- **The `secrets` volume.** Secret values are never in a backup. A restored node marks the secret of each live installation that the signer no longer holds as `missing` and writes `secret.lost`; the member sets it again. See the paragraph on the `secrets` volume in [Restore](#restore).
- **The pod admin key** in the `control` volume. It is never backed up; the node keeps the one it has or makes a new one. See the list under [Restore](#restore).
- **The session ceiling** (`session-ceiling` in the state directory). It is not part of a backup; a restored node fences session replays on its start time for its first start. See [the controller's state directory](../docs/crates/stratum-controller.md).
- **The signer's backup recipients.** A restored node's signer has none: the first backup there is refused with exit 19 naming the signer and the command even though the configuration still lists recipients. Set them again before the first backup with `stratum-instance <instance> node run --rm -T signer-recipients recipients --keys /keys set <recipient>`.

## Upgrading a Step 3b-1 deployment

A Step 3b-1 deployment already has the signer, `keymove` done and schema version 4. From 3b-1 only the proxy, the installer and the tenant project are new; the store's schema does not change.

1. Take a backup and copy it off the volume.
2. Prepare the host with `deploy/host/stratum-host.sh` (`check`, `prepare --dry-run`, `prepare`, `check`); see [Host preparation](#host-preparation-3b-2). Write the node env file with the two bridge paths it derived.
3. Rebuild and restart the node project. The node gains `proxy-run` and the runner bridge; the gate and the signer are unchanged in shape, and `proxy` is new:

   ```sh
   docker compose -f deploy/compose.yml --env-file <node env file> up -d --build
   ```

   The new `proxy-run` volume is created empty on this start.
4. Start the tenant project as the tenant daemon user ([The tenant project](#the-tenant-project-3b-2)), with the node DID from `stratum status`.
5. Build, load and approve the job images.

There is no downgrade except by restoring the backup from step 1 with the Step 3b-1 images.

## Upgrading a Step 3a deployment

From Step 3b-2 this upgrade has two extra steps. **Before** the upgraded node first starts, prepare the host ([Host preparation](#host-preparation-3b-2)) and write the node env file: the node bind-mounts the runner bridge with `create_host_path: false` and does not start without it. **After** the node is up, start the proxy (`up -d --build proxy`) and the tenant project ([The tenant project](#the-tenant-project-3b-2)). The contract lists the installer after the proxy; the bind makes it come first.

1. Take a backup and copy it off the volume.
2. Upgrade the gate first (it accepts both Step 3a and Step 3b-1 directories):

   ```sh
   docker compose -f deploy/compose.yml up -d --build gate
   ```

3. Stop the node, move the version 1 keystore from `state` into `keys` with `keymove`, and set the signer's export recipients:

   ```sh
   docker compose -f deploy/compose.yml stop node
   docker compose -f deploy/compose.yml --profile keymove run --rm -T keymove
   docker compose -f deploy/compose.yml --profile signer-recipients run --rm -T signer-recipients \
     recipients --keys /keys set "<age1pq1...>"
   ```

   Running `keymove` again changes nothing. `stratumd` refuses to start while `node-key` or any `.node-key.tmp-*` file remains in `state`.
4. Start the signer and the upgraded node (which migrates SQLite in place to schema version 4):

   ```sh
   docker compose -f deploy/compose.yml up -d --build signer node pod
   ```

There is no downgrade: a Step 3a `stratumd` refuses schema version 4 and leaves it unchanged.

## Upgrading a Step 2 deployment

From Step 3b-2 this upgrade has two extra steps. **Before** the upgraded node first starts, prepare the host ([Host preparation](#host-preparation-3b-2)) and write the node env file: the node bind-mounts the runner bridge with `create_host_path: false` and does not start without it. **After** the node is up, start the proxy (`up -d --build proxy`) and the tenant project ([The tenant project](#the-tenant-project-3b-2)). The contract lists the installer after the proxy; the bind makes it come first.

The order matters, because a Step 2 gate cannot read a directory that lists a suspended member: it would keep its old directory until its lease ran out and then refuse every tenant.

1. Take a backup, copy it off the volume, and check it by restoring it into a separate project (see [Restore](#restore)).
2. Upgrade the gate first:

   ```sh
   docker compose -f deploy/compose.yml up -d --build gate
   ```

3. Stop the node, move its version 1 keystore from `state` into `keys`, and set the signer's export recipients (as in [Upgrading a Step 3a deployment](#upgrading-a-step-3a-deployment), step 3):

   ```sh
   docker compose -f deploy/compose.yml stop node
   docker compose -f deploy/compose.yml --profile keymove run --rm -T keymove
   docker compose -f deploy/compose.yml --profile signer-recipients run --rm -T signer-recipients \
     recipients --keys /keys set "<age1pq1...>"
   ```

4. Then the signer, the node and the pod server:

   ```sh
   docker compose -f deploy/compose.yml up -d --build signer node pod
   ```

   `stratumd` migrates the database in one transaction on first start, through every intermediate version. `/readyz` then shows a different configuration hash, because Step 3a adds two settings with defaults (see [Settings added in Step 3a](#settings-added-in-step-3a)).
5. Suspend nobody until all of this is done.

There is no downgrade. A Step 2 `stratumd` refuses the migrated database and leaves it unchanged; going back means restoring the backup from step 1 with the Step 2 images.

## Upgrading a Step 1 deployment

From Step 3b-2 this upgrade has two extra steps. **Before** the upgraded node first starts, prepare the host ([Host preparation](#host-preparation-3b-2)) and write the node env file: the node bind-mounts the runner bridge with `create_host_path: false` and does not start without it. **After** the node is up, start the proxy (`up -d --build proxy`) and the tenant project ([The tenant project](#the-tenant-project-3b-2)). The contract lists the installer after the proxy; the bind makes it come first.

There is nothing to do to the volume. The Step 1 project used the same project name (`stratum`), the same volume (`stratum_state`), the same mount point (`/var/lib/stratum`) and the same state directory (`/var/lib/stratum/state`). The node service keeps all four.

1. Take a backup and copy it off the volume, as above.
2. Stop the Step 1 node, build the new images, move the version 1 keystore from `state` into `keys`, and set the signer's export recipients:

   ```sh
   docker compose -f deploy/compose.yml stop node
   docker compose -f deploy/compose.yml build
   docker compose -f deploy/compose.yml --profile keymove run --rm -T keymove
   docker compose -f deploy/compose.yml --profile signer-recipients run --rm -T signer-recipients \
     recipients --keys /keys set "<age1pq1...>"
   ```

3. Start the new project:

   ```sh
   docker compose -f deploy/compose.yml up -d
   ```

   The new `stratumd` migrates the database in one transaction on first start, through every intermediate version. `/readyz` then shows a different configuration hash, because Steps 2 and 3a add eight settings with defaults. A Step 1 node has no gate to upgrade first, so the order in the previous section does not apply.
4. [Set the canonical origin](#set-the-canonical-origin) and restart the node.

The new `keys` volume is created by `keymove`; `run`, `control`, `pods`, `signer-admin` and `signer-app` on the first start. The old `stratum-node:0.1.0-alpha.1` image can then be removed.

## After a version bump: refresh the pins

`deploy/Cargo.lock` and `deploy/stratum-node-cli.sha256` describe the published crates at the version in the Dockerfile's `STRATUM_VERSION` argument. After bumping the workspace version and publishing `stratum-node-core`, `stratum-node-config` and `stratum-node-cli`:

```sh
sh deploy/refresh-lock.sh
```

It checks that the root manifest carries the Dockerfile's version and builds the deployment workspace in a temporary directory, seeded with the repository's `Cargo.lock` so that only the two published libraries change source. It then proves the lock complete with `--locked`, and checks the client's archive hash against the crates.io index before writing both files. Commit them with the bump.

To move the pod server or `cargo-auditable`, change its argument in the Dockerfile and record the new archive's SHA-256 (from `https://static.crates.io/crates/<name>/<name>-<version>.crate`, cross-checked against the crates.io index) in its `.sha256` file.
