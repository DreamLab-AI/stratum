# Step 2 deployment: build report

> Written before the network split. The Compose file now has four narrow networks and the gate mounts the socket volume read-only; see the contract's Deployment section. The lock and client hash were regenerated when `0.1.0-alpha.2` was published.

Date: 4 December 2026. Scope: `deploy/` and `.dockerignore`. Nothing is committed, and no crate was edited. Docker could not be run in this environment, so nothing here has been built or started. What was checked statically, and how, is stated against each item. Everything that could only be checked on the target host is listed under [Unverified assumptions](#unverified-assumptions-check-each-on-the-host).

## Outcome

- **`deploy/Dockerfile`** has three runtime targets, `node`, `gate` and `pod`.
  - The pod server is built from its crates.io archive at `0.5.0-alpha.26`, verified before unpacking, and built with its packaged lock file.
  - Every Rust binary is built with `cargo-auditable` 0.7.8, and a check fails the build if a binary lacks `.dep-v0`.
  - `STRATUM_BUILD_LOCK_SHA256` is set from `deploy/Cargo.lock` at compile time.
- **`deploy/compose.yml`** defines `node`, `gate`, `pod` and `restore` (the last behind a profile), four volumes, and the networks `pods` (internal) and `published`.
- **`deploy/registry-workspace.sh`** now builds five internal members.
- **`deploy/refresh-lock.sh`** is new. It regenerates the lock and the client hash after publishing.
- **`deploy/solid-pod-rs-server.sha256`** and **`deploy/cargo-auditable.sha256`** are new.
- **`deploy/README.md`** is rewritten.
- **`.dockerignore`** is now an allow-list.
- `deploy/Cargo.lock` and `deploy/stratum-node-cli.sha256` are **not** regenerated, as instructed. They still describe `0.1.0-alpha.1` with three members, so the image build fails at `--locked` until the lead runs `sh deploy/refresh-lock.sh` after publishing `0.1.0-alpha.2`.

## Recorded hashes

| Archive | SHA-256 | How checked |
|---|---|---|
| `solid-pod-rs-server-0.5.0-alpha.26.crate` | `957995a51e37bbd78263b379cc9e8528649b22d2a2ba366013ec6392228384a4` | Downloaded from `static.crates.io` and hashed. Equal to the `cksum` of that version in the sparse index (`index.crates.io/so/li/solid-pod-rs-server`). |
| `cargo-auditable-0.7.8.crate` | `fb53604bb3adb21bf08e2ba8277a9b6aa33e3d67345adf53f9889a71b3978cf2` | Downloaded and hashed. Equal to the index `cksum`. 0.7.8 is the newest release and is not yanked. The archive ships a `Cargo.lock`, so `--locked` applies. |

**The pod server's archive carries a `Cargo.lock`** (`solid-pod-rs-server-0.5.0-alpha.26/Cargo.lock`, 482 packages; every `solid-pod-rs*` sibling is a registry entry). No lock file had to be generated for it.

## The pod server's system build dependencies

How they were determined: `cargo tree --locked -e normal,build --target x86_64-unknown-linux-gnu` on the unpacked archive with default features. I listed every crate that has a build script linking native code, then traced each with `-i`.

| Crate | Pulled in by | Needs |
|---|---|---|
| `ring` 0.17.14 | `rustls` ← `reqwest` ← `oauth2`/`openidconnect` ← `solid-pod-rs` | A C compiler, through `cc`. Pre-generated assembly ships in the crate for x86_64 and aarch64 Linux, so no perl or nasm is needed. |
| `secp256k1-sys` 0.10.1 | `secp256k1` ← `bitcoin` ← `solid-pod-rs` | A C compiler, through `cc`. |

- `libsqlite3-sys` appears in the lock but only through a dev-dependency (`solid-pod-rs-activitypub`, for tests). It is not in the default build.
- There is no `openssl-sys`, `pkg-config` use, `cmake`, `bindgen`, `protoc` or `libgit2`.
- The C compiler (`gcc`, `libc6-dev`) is already in `rust:1.99-slim-bookworm`; Step 1 relied on it for rusqlite's bundled SQLite. The builder adds only `binutils`, for `readelf`.

**Local confirmation.** I built the pod server from the verified archive here, outside any workspace, with `cargo auditable build --release --locked --bin solid-pod-rs-server`. The packaged lock was accepted, and 342 crates compiled in 49 s.
- The `.dep-v0` check passed on the result.
- Its dynamic dependencies are `libgcc_s.so.1`, `libm.so.6`, `libc.so.6` and `ld-linux-x86-64.so.2`, all present in `distroless/cc-debian12`.
- `--version` prints `solid-pod-rs-server 0.5.0-alpha.26`.
- This host's compiler is not Debian's, so this confirms the dependency set, not the image build itself.

## What each file does

### `deploy/Dockerfile`

There are three version `ARG`s, each defined once at the top and re-declared without a value in each stage that uses it:
- `STRATUM_VERSION=0.1.0-alpha.2`
- `SOLID_POD_RS_SERVER_VERSION=0.5.0-alpha.26`
- `CARGO_AUDITABLE_VERSION=0.7.8`

Both base images keep Step 1's digests.

| Stage | Does |
|---|---|
| `tools` | The digest-pinned `rust:1.99-slim-bookworm`, plus `binutils`. Installs `cargo-auditable` with `--locked` and checks its cached archive against `deploy/cargo-auditable.sha256`. Writes `/usr/local/bin/assert-auditable`, which exits non-zero for any binary whose `readelf -S -W` has no `.dep-v0` section, and prints each binary's `NEEDED` libraries. |
| `workspace` | Fails unless the root `Cargo.toml` carries `version = "${STRATUM_VERSION}"`. Builds the registry workspace with `registry-workspace.sh` and copies in `deploy/Cargo.lock`. Computes the lock's SHA-256 and exports it as `STRATUM_BUILD_LOCK_SHA256` in the same `RUN` as the build. The controller reads it with `option_env!` at `crates/stratum-controller/src/api/public.rs:21`. Then runs `cargo auditable build --release --locked` for `stratumd`, `stratum-gate` and `stratum-pod-launch` (`--bin` only, so the launcher's test stand-in is never built) and asserts the section in all three. Creates the empty mount points `/vol/{state,run,control,pods}` as 65532:65532 `0700`. |
| `client` | `cargo auditable install stratum-node-cli --version =${STRATUM_VERSION} --locked`, then checks the cached archive against `deploy/stratum-node-cli.sha256`, as Step 1 did. Asserts the section. |
| `podserver` | `ADD`s the archive from `static.crates.io`, which needs no curl or wget. Runs `sha256sum -c` against `deploy/solid-pod-rs-server.sha256` **before** unpacking. Unpacks it under `/pod`, outside `/src` and `/build`, so no parent `[workspace]` can claim it. Requires the packaged `Cargo.lock`, builds with `cargo auditable build --release --locked --bin solid-pod-rs-server` and default features, and asserts the section. |
| `gate` | Distroless nonroot: `stratum-gate`, and the mount point `/var/lib/stratum-run`. The entrypoint has no default flags; Compose gives them. |
| `pod` | Distroless nonroot: `stratum-pod-launch`, and `solid-pod-rs-server` at `/usr/local/bin/solid-pod-rs-server`, the launcher's default `--server`. Mount points `/var/lib/stratum-control` and `/var/lib/stratum-pods`. The entrypoint is the launcher. |
| `node` | Distroless nonroot: `stratumd` and `stratum`, with all four mount points. It is last, so a build with no `--target` gives the node image as in Step 1. The default `CMD` is Step 1's (no pods); Compose gives the Step 2 command. |

Every runtime target is built only from the stages it copies from, so building `gate` does not build the client or the pod server.

### `deploy/compose.yml`

- Project `stratum`. A YAML anchor applies the same hardening to every service: user `65532:65532`, `read_only`, `cap_drop: [ALL]`, `no-new-privileges:true`, and tmpfs `/tmp`.
- `restart: unless-stopped`, as in Step 1. `restore` has `restart: "no"`.
- **Services.**
  - **`node`**: `serve --state-dir /var/lib/stratum/state --listen 0.0.0.0:7460 --bind-private-network --run-dir /var/lib/stratum-run --control-dir /var/lib/stratum-control --pod-upstream pod:3000 --pod-data-dir /var/lib/stratum-pods`. Port `127.0.0.1:${STRATUM_NODE_PORT:-7460}:7460`. Networks `pods` and `published`.
  - **`gate`**: `--listen 0.0.0.0:7461 --bind-private-network --upstream pod:3000 --run-dir /var/lib/stratum-run`. Port `127.0.0.1:${STRATUM_GATE_PORT:-7461}:7461`. Networks `pods` and `published`. Its only volume is `run`, so no mount contains the admin key (E2.18).
  - **`pod`**: `--control-dir /var/lib/stratum-control --pod-root /var/lib/stratum-pods --listen-host 0.0.0.0 --listen-port 3000`. Network `pods` only. No ports and no environment.
  - **`restore`**: profile `restore`, `network_mode: none`, the node image. It mounts `state` and `pods` read-write, plus a read-only bind of `${STRATUM_RESTORE_INPUT:-./restore-input}` at `/restore` with `create_host_path: false`. Its default command is `restore --from /restore/backup --identity-file /restore/identity --expect-node-did ${STRATUM_RESTORE_NODE_DID:-} --state-dir /var/lib/stratum/state --pod-data-dir /var/lib/stratum-pods`. `verify-restore` is run by overriding the command.
- **Volume layout.**
  - `state` is mounted at the parent `/var/lib/stratum`, so `--state-dir` is a subdirectory of the mount, as the controller report requires.
  - No mount point is nested in another volume.
  - The pod server's data root (`JSS_ROOT`, from `--pod-root`), the node's `--pod-data-dir` and restore's `--pod-data-dir` are the same directory, the `pods` mount point itself. The controller backs up and verifies `pods/<pk>/` relative to it. Restore needs it to exist and be empty, and stages inside it so that installing is a rename on the mount (`restore.rs` `check_pod_destination`).
  - The brief asked for "the subdirectory the pod server writes to" to be pre-created. I deliberately created nothing inside the mount point: anything the image put there would be copied into a new volume and make restore into fresh volumes refuse with "pod data destination is not an empty directory". The pod server creates `pods/`, `.server/` and `.solid-pod-locks/` itself, as 65532, in a root it owns.
- **No `depends_on`.** This departs from the brief.
  - Nothing needs ordering: the gate retries `gate.sock` with backoff (`poller.rs`), the launcher waits for the control files for ever (`--wait-secs 0`), and the controller's reconciler retries the pod server.
  - E2.29 requires that stopping the controller does not interrupt tenants. Without dependencies, `docker compose stop node` or `restart node` cannot reach the gate or the pod server, however the installed Compose version treats dependents.
  - Volume initialisation does not depend on order either, because every image carries identical mount points (next assumption).
- **Second project.** No `container_name`, and no external or fixed `name:` on volumes or networks. `-p other` with the two port variables gives a disjoint set. The image tags are shared, which is harmless.

### `deploy/registry-workspace.sh`

- The internal list is now `stratum-store stratum-signer stratum-controller stratum-gate stratum-pod-launch`, held in one variable that drives both the copy and the `members` line.
- The path removal for the two published libraries is unchanged.
- `stratum-node-cli` is not a member.
- **Checked:** `bash -n`. Run against this tree, it produced the five-member manifest, and `cargo metadata` on it (seeded with the root lock) added only the two registry libraries.

### `deploy/refresh-lock.sh`

1. Reads the version from the Dockerfile's `STRATUM_VERSION` (one source) and refuses unless the root manifest carries the same.
2. Builds the registry workspace in a `mktemp -d`, **seeded with the root `Cargo.lock`**. Runs `cargo metadata` to let cargo make the minimal change, then `cargo metadata --locked` to prove completeness.
3. Requires both libraries to be registry entries with checksums at that version.
4. Downloads the client archive and compares its SHA-256 with the sparse-index `cksum`.
5. Writes both files only when every step has passed.

This departs from the brief's `cargo generate-lockfile`. That command re-resolves every dependency to the newest on the day, so it is not deterministic and would drift the image away from the versions the tests ran against. Step 1's committed lock is a strict subset of the root lock (every package and version in it appears in the root lock), so seeding matches the precedent.

**Checked:**
- `bash -n` passes.
- On the real tree it refuses with "the root Cargo.toml version is not 0.1.0-alpha.2", which is correct before the bump.
- In a scratch copy with the Dockerfile argument set to the published `0.1.0-alpha.1`, it ran to completion. It wrote a 249-package lock, and its client hash `4c0c4e86…e0a4` equals the committed `deploy/stratum-node-cli.sha256`.

### `.dockerignore`

An allow-list: `*`, then the root `Cargo.toml`, the five internal crate directories and the five `deploy/` inputs the build copies, then `**/target`.
- No docs, evidence, assets, backups, restore input or target directories enter the context.
- The crates' `tests/` directories stay in, because `stratum-gate` declares `[[test]] path = "tests/real_pod.rs"` and cargo checks declared target paths when it loads a manifest.
- No internal crate uses `include_str!` or `include_bytes!`, or has a `build =` or `readme =` key that would need anything else.

### `deploy/README.md`

Covers:
- the three services and what each holds;
- the volume table;
- start, claim, and setting the canonical origin (with the required node restart);
- a second project;
- the host-reachability checks;
- back up, and copy off;
- restore with the profile, with exact commands, everything stopped, and fresh volumes;
- the Step 1 upgrade;
- refreshing the pins.

It contains no host names, addresses other than loopback, user names or local paths. The canonical origin is written as `https://<canonical origin>` and referred to the contract.

## Upgrade from Step 1

The Step 1 Compose file had project `stratum`, volume `state` mounted at `/var/lib/stratum` and `--state-dir /var/lib/stratum/state`, with backups at the default `/var/lib/stratum/backups`. The Step 2 node service keeps all four, so an existing `stratum_state` volume is used unchanged.

The operator has to:
- run `up -d --build`, after which the database migrates on first start (E2.26);
- set `node.canonical_origin`, which defaults to empty and is redeploy-class, and restart the node.

Step 1 backups restore with the same restore command: a backup with no pod archive and no members installs no pod data (`restore.rs`, the `(None, Some)` arm).

## Unverified assumptions: check each on the host

1. **Volume ownership on first mount.** A new named volume takes the owner and mode (65532:65532, `0700`) of the image's directory at the mount point. This must also hold when the first container to mount it does so **read-only**: the node mounts `pods` read-only, and the pod container mounts `control` read-only. After the first `up` on fresh volumes, check:

   ```sh
   for v in state run control pods; do sudo stat -c "$v %u:%g %a" "$(docker volume inspect -f '{{.Mountpoint}}' stratum_$v)"; done
   ```

   Each line must read `65532:65532 700`.
2. **`COPY --from=… --chown=65532:65532`** of an empty directory creates the destination with the source's mode `0700`. Step 1 relied on this for `state`.
3. **`ADD <url>` with an `ARG` in the URL** works under `# syntax=docker/dockerfile:1`, and the build host can reach `static.crates.io` and the Debian mirrors (for `apt-get install binutils`).
4. **`cargo auditable install`** honours `--locked`, `--version` and `--root` as `cargo install` does, and leaves the archive in `$CARGO_HOME/registry/cache`.
5. **`.dep-v0` survives in `stratumd`, `stratum-gate` and `stratum`.**
   - It survives the workspace's release profile (`lto = "thin"`, `strip = "symbols"`, `panic = "abort"`): I confirmed this here for `stratum-pod-launch`.
   - It is also present in the pod server built with its own profile.
   - I could not build the gate, the controller or the client against the registry, because they need the unpublished `0.1.0-alpha.2` core: the gate failed on `MemberState`, `PodPath`, `UnverifiedRequest` and `is_valid_pod_query`, which are absent from `0.1.0-alpha.1`.
   - The build's assertion decides.
6. **The pod port is unreachable from the host.**
   - `internal: true` removes the route out, but a Linux host can sometimes reach a container's bridge address directly, depending on the Docker version.
   - Run the README's "Check what the host can reach" loop.
   - If it prints `REACHABLE`, the deployment needs gateway isolation on the `pods` network (recent Docker releases have a bridge option for this; verify it on the host's version), and E2.29 fails until then.
7. **The Compose file is accepted by `docker compose config`.** Running it was denied here. I parsed it with PyYAML only: four services with the hardening merged in, the expected volumes, networks, ports and profile. The `<<:` merge key and `bind.create_host_path` are standard Compose spec features but were not validated by Compose itself.
8. **`create_host_path: false` on the restore bind** is evaluated only when `restore` is run, not by `up` (where the profile is inactive). A missing input directory then fails `run restore` with a clear error rather than creating a root-owned directory.
9. **Service-name resolution and `Host`.**
   - `pod` resolves from the node and the gate on the `pods` network.
   - The pod server accepts the controller's `Host: pod:3000` on `/_admin/provision/…` and NodeInfo. This was read in source, not observed: `JSS_ALLOWED_HOSTS` is not among the eight variables, and an empty allowed-hosts list permits every host (`src/lib.rs:542` and `src/main.rs:184` in the published `0.5.0-alpha.26` archive).
10. **Writable paths.** With default features, the pod server writes nowhere but `JSS_ROOT` and possibly `/tmp`. Its temp-file users are all in the `forge` crate, which is not in the default build.
11. **The rootless-Docker `nsenter` command** in the README's restore section.
12. **`docker cp <container>:/var/lib/stratum/backups -`**, used in the README to list backups, works against a distroless container. It uses the archive API, not a shell.
13. **The gate may need only a read-only `run` mount.** Connecting to a Unix socket does not write to the filesystem, and Linux exempts sockets from the read-only-mount check. I kept read-write as the brief says, but read-only would remove the problem in item 7 below. Check on the host: change the gate's mount to `run:/var/lib/stratum-run:ro`, start, and confirm the gate receives a directory (pod routes stop answering 503 once the node has an origin).
14. **No Stratum listener on the host's own addresses** (E2.29). The README now has the check: `curl` to the host's non-loopback address on 7460 and 7461 must fail, from the host and from another machine on the network. `ss` alone is not enough when the userland proxy is off.

## Problems in the contract's "Deployment" section

1. **Restore has no input.** The section mounts only the state and pod data volumes into `restore`. But the backup lives in the state volume being replaced, and the `age` identity must come from outside. I added a read-only host bind. The section should name it, and should say that its files must be readable by UID 65532 with the identity at `0600` (`restore.rs` `read_identity` refuses group or other bits). Under rootful Docker that means a `chown 65532:65532` by the operator.
2. **Bring-up is incomplete.** `node.canonical_origin` defaults to empty and is `redeploy`, so the sequence is start, claim, apply the origin, restart the node. Until then the launcher waits and the gate answers 503. E2.29 should include the apply and the restart.
3. **"`pod` sits on a network marked internal … only `gate` and `node` publish a port".** A port cannot be published from an internal network, so a second, non-internal network for the published ports is implied but not stated. The section should state it. The node and the gate therefore keep a route out, which the contract does not discuss.
4. **"The pod server's port is not reachable from the host"** (E2.29) does not follow from `internal: true` alone. See assumption 6. It needs the explicit check, and possibly gateway isolation.
5. **Fresh volumes for restore.** The section does not say how they come about. In the same project they need `down` and `docker volume rm <project>_state <project>_pods`, which deletes the backups inside the state volume. The README says to copy them off first. Restoring under another project name avoids this.
6. **The node's administrator listener is reachable from the gate and pod containers.**
   - The node listens on `0.0.0.0:7460` with `--bind-private-network`, whose description says the network namespace is private. Since the node joins the shared `pods` network, the gate and the pod server can reach port 7460 directly.
   - Every administrator route still needs the administrator's signature, so this stays inside the "any local user can reach the loopback ports" model.
   - However, the trust boundary's list of what a compromised gate exposes is now incomplete: it gains the node's unauthenticated routes (`/readyz`, the setup page and, before the claim, the bootstrap route).
   - Fix: bind `--listen` to a fixed node address on `published`. That needs a parameterised subnet so a second project can still run. I left this for the lead to decide.
7. **A compromised gate can stop the controller restarting.** It mounts `run` read-write, as the section says, so it can put a regular file at `gate.sock` or `tenant.sock`. The controller replaces only a leftover socket, and refuses to start on any other file (controller report, "Sockets"). A read-only mount for the gate probably works (assumption 13) and would remove this.
8. **The version repeats outside the Dockerfile.** It appears in the three Compose image tags and the README's install line. `refresh-lock.sh` now refuses to run if any of them disagrees with `STRATUM_VERSION`, so a bump cannot leave them stale. Checked: with one tag left at `0.1.0-alpha.1` it names the line and exits 1.

## Not done

- No image built, no container started, no `docker compose config`: Docker is not available to me here, by instruction and by permission.
- `deploy/Cargo.lock` and `deploy/stratum-node-cli.sha256` are not regenerated (see Outcome).
