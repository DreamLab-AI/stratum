---
id: DEP-01
title: The Step 1 container image and compose project
area: deploy
governing: [docs/expectations/step-1.md, docs/design/ADR.md, deploy/README.md]
adrs: [D01, D08, D12, D14]
sources:
  - deploy/Dockerfile
  - deploy/compose.yml
  - deploy/registry-workspace.sh
  - deploy/Cargo.lock
  - deploy/stratum-node-cli.sha256
  - deploy/README.md
  - docs/expectations/step-1.md
  - docs/design/ADR.md
  - .github/workflows/ci.yml
  - crates/stratum-controller/src/main.rs
  - crates/stratum-controller/src/server.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/api/public.rs
  - crates/stratum-node-config/src/schema.rs
verified_commit: d93cefc7c7cf8264b0d3ad6f0f49bdf1e9eee134
---
## For developers

`deploy/` turns the workspace into one runnable container: `stratumd` serving the loopback API, with the `stratum` client copied in beside it. It is the only place in the repository where the published crates are consumed from crates.io rather than from their directories, which is how expectation E1.18 (`docs/expectations/step-1.md:60`) is met: the image proves that the three published crates work as published.

Read this topic to learn where each binary's code comes from, why the daemon binds a non-loopback address inside the container and why that is still loopback-only from the host's point of view, what the compose project hardens, and which promises of the contract and of ADR D01 the image does not keep yet.

The build is two stages. The first (`deploy/Dockerfile:18`) rewrites the workspace so that only the three internal crates are members and the two published libraries resolve from the registry (`deploy/registry-workspace.sh:23`), copies in the committed deployment lock file, builds `stratumd` with `--locked` (`deploy/Dockerfile:31`), then installs `stratum` from crates.io and checks the downloaded archive against a committed SHA-256 (`deploy/Dockerfile:35`). The second stage is distroless and runs as UID 65532 (`deploy/Dockerfile:44`, `deploy/Dockerfile:50`).

What this topic does not cover: the daemon's boot sequence and HTTP surface (NODE-03), the restore mechanics run in a one-off container (FLOW-02), or the CLI's setup flow (PUB-03, FLOW-01).

## For the business

The node ships as one container that only the machine running it can reach. There is no encryption on the wire and no remote administration in this step, so the deployment's whole security posture rests on the port being published to the host's own loopback address and nowhere else. An operator who edits that line in the compose file exposes an unauthenticated setup page and, before the node is claimed, a bootstrap route to the network.

The image is built from the public crates exactly as anyone could download them, with checksums committed, so what runs on the host is the same code a third party can inspect. Backups are written inside the same storage volume as the state they protect; the operator has to copy them somewhere else for them to be worth anything. The health endpoint's "which image is this" field is empty in this deployment, so monitoring cannot yet tell two builds apart from the outside.

## DEP-01.1 Where each binary's code comes from

```mermaid
flowchart TB
    subgraph REPO["this repository"]
        INT["stratum-store, stratum-signer,<br/>stratum-controller sources<br/>deploy/Dockerfile:22"]
        RW["registry-workspace.sh rewrites members<br/>and drops the path of the two libraries<br/>deploy/registry-workspace.sh:23"]
        LOCK["deploy/Cargo.lock, registry source<br/>with checksum for node-config and node-core<br/>deploy/Cargo.lock:1844"]
        SUM["committed archive SHA-256<br/>deploy/stratum-node-cli.sha256:1"]
    end
    subgraph CRATES["crates.io"]
        LIB["stratum-node-core<br/>stratum-node-config<br/>deploy/Cargo.lock:1858"]
        CLI["stratum-node-cli 0.1.0-alpha.1<br/>with the lock file it ships"]
    end
    subgraph BUILD["build stage, digest-pinned rust image<br/>deploy/Dockerfile:18"]
        B1["cargo build --release --locked<br/>-p stratum-controller<br/>deploy/Dockerfile:31"]
        B2["cargo install --locked, then<br/>sha256sum -c on the archive<br/>deploy/Dockerfile:35"]
    end
    INT --> RW --> B1
    LOCK --> B1
    LIB --> B1
    CLI --> B2
    SUM --> B2
    B1 --> D["stratumd"]
    B2 --> S["stratum"]
```

**What it shows.** `stratumd` is compiled from the repository's internal crates against the two published libraries, whose versions and checksums are fixed by `deploy/Cargo.lock`. `stratum` is not compiled against that lock file at all: it is installed from crates.io with its own shipped lock and pinned by an archive checksum.

**Why it is this way.** E1.18 (`docs/expectations/step-1.md:60`) requires the published crates to come from crates.io with a committed lock file, and the contract change that moved `restore`, `verify-restore` and `audit verify` into `stratumd` (`docs/expectations/step-1.md:98`) made the CLI depend only on the two published libraries, so it can be installed from the registry on its own. The script and the lock share one generator so the lock always describes what the image compiles (`deploy/registry-workspace.sh:6`).

**Tension (E1.18 check vs deploy):** the check for E1.18 says the deployment lock file names the registry source "with checksums for the three crates" (`docs/expectations/step-1.md:60`), but `deploy/Cargo.lock` carries entries only for `stratum-node-config` and `stratum-node-core` (`deploy/Cargo.lock:1844`, `deploy/Cargo.lock:1858`); `stratum-node-cli` is pinned by a separate archive digest (`deploy/stratum-node-cli.sha256:1`, checked at `deploy/Dockerfile:37`).

**Invariant:** the deployment manifest can never silently fall back to a path dependency on a published crate: the script fails if any `crates/stratum-node-` path survives the rewrite (`deploy/registry-workspace.sh:30`).

## DEP-01.2 The two image stages and what reaches the runtime

```mermaid
flowchart TB
    subgraph S1["stage build"]
        R["rust 1.99 slim bookworm<br/>pinned by sha256 digest<br/>deploy/Dockerfile:18"]
        V["volume root created 0700<br/>owned by 65532<br/>deploy/Dockerfile:41"]
    end
    subgraph S2["runtime stage"]
        DL["distroless cc debian12 nonroot<br/>pinned by sha256 digest<br/>deploy/Dockerfile:44"]
        BIN["stratumd and stratum in /usr/local/bin<br/>deploy/Dockerfile:46"]
        VOL["/var/lib/stratum, chown 65532<br/>deploy/Dockerfile:48"]
        U["USER 65532<br/>deploy/Dockerfile:50"]
        EP["ENTRYPOINT stratumd, CMD serve<br/>--state-dir /var/lib/stratum/state<br/>--bind-private-network<br/>deploy/Dockerfile:58"]
    end
    R --> BIN
    V --> VOL
    DL --> BIN --> U --> EP
    VOL --> U
```

**What it shows.** Only the two binaries and an empty, private volume root cross from the build stage to a distroless runtime with no shell. The daemon runs unprivileged and its default command serves with an explicit state directory inside the volume.

**Why it is this way.** ADR D01 asks for digest-pinned builder and distroless runtime bases with no floating `apt-get` (`docs/design/ADR.md:7`); both `FROM` lines carry a digest and neither stage installs packages. A named volume copies ownership and mode from the image path it is mounted on, so creating `/var/lib/stratum` as `0700` for UID 65532 gives a fresh volume the right owner (`deploy/Dockerfile:39`). The state directory itself is created by the daemon at boot (`crates/stratum-controller/src/boot.rs:144`).

**Drift (ADR D01 vs deploy):** ADR D01 names `cargo-deny`, `cargo-audit` and `cargo-auditable` as supply-chain gates "from Step 1" (`docs/design/ADR.md:7`). Repository CI runs `cargo-deny` (`.github/workflows/ci.yml:37`), but nothing runs `cargo-audit`, and the image build embeds no `cargo-auditable` SBOM (`deploy/Dockerfile:31`, `deploy/Dockerfile:35`).

**Invariant:** the default backup directory lies inside the same volume as the state directory: `storage.backup_dir` defaults to `/var/lib/stratum/backups` (`crates/stratum-node-config/src/schema.rs:471`) while the image serves `/var/lib/stratum/state` from the one volume (`deploy/Dockerfile:51`).

**Debt:** the compose file and the guide both tell the operator to copy backups off the volume (`deploy/compose.yml:20`, `deploy/README.md:46`), but nothing in the deployment does so, so a lost volume loses state and backups together.

## DEP-01.3 Why a non-loopback bind is still loopback-only

```mermaid
flowchart TB
    H["host loopback, port 7460<br/>published by compose<br/>deploy/compose.yml:18"]
    subgraph NS["container network namespace"]
        L["listener on all container interfaces<br/>--listen with --bind-private-network<br/>deploy/Dockerfile:58"]
        CK{"override given and<br/>scope LoopbackOnly?<br/>crates/stratum-controller/src/boot.rs:140"}
        RF["refuse start, non-loopback listen<br/>crates/stratum-controller/src/boot.rs:141"]
        CF["configured listen.address<br/>always required loopback<br/>crates/stratum-controller/src/boot.rs:186"]
        W["warn at start, caller asserted<br/>a private network<br/>crates/stratum-controller/src/server.rs:252"]
        HP["Host and Origin rules unchanged<br/>crates/stratum-controller/src/server.rs:71"]
    end
    H --> L --> CK
    CK -- "yes" --> RF
    CK -- "no, PrivateNetwork" --> W --> HP
    CF -. "used only without --listen" .-> HP
```

**What it shows.** Inside the container the daemon binds every interface, because a published port arrives on the container's own interface and never on its loopback. The flag that allows it is accepted only together with `--listen` (`crates/stratum-controller/src/main.rs:56`) and relaxes nothing but the bind check: request `Host` must still be a loopback name or literal.

**Why it is this way.** Added by the contract change for `--bind-private-network` (`docs/expectations/step-1.md:113`): the flag is the operator's statement that the namespace is private and the port is published on the host's loopback address only. The compose file carries that statement as a port mapping prefixed with the host's loopback address (`deploy/compose.yml:5`).

**Invariant:** a configured `listen.address` can never open a non-loopback socket, with or without the flag; only an explicit `--listen` override can (`crates/stratum-controller/src/boot.rs:185`, `crates/stratum-controller/src/boot.rs:186`).

**Open:** the guarantee that the host port is loopback-only lives in one line of `deploy/compose.yml` (`deploy/compose.yml:18`) that nothing checks; the daemon cannot see how its port was published, so a mapping changed to all host interfaces would start without complaint apart from the start-up warning (`crates/stratum-controller/src/server.rs:252`). Who owns that check before Step 2 brings TLS?

## DEP-01.4 Compose hardening and what `/readyz` reports from it

```mermaid
flowchart TB
    subgraph SVC["service node"]
        P["port published on host loopback only<br/>deploy/compose.yml:18"]
        V["named volume state<br/>mounted at /var/lib/stratum<br/>deploy/compose.yml:22"]
        RO["read-only root filesystem<br/>tmpfs on /tmp<br/>deploy/compose.yml:23"]
        CAP["cap_drop ALL<br/>deploy/compose.yml:26"]
        NNP["no-new-privileges<br/>deploy/compose.yml:29"]
        ENV["no environment section, so<br/>STRATUM_IMAGE_DIGESTS is unset<br/>deploy/compose.yml:11"]
    end
    subgraph D["stratumd"]
        E["read STRATUM_IMAGE_DIGESTS,<br/>absent gives None<br/>crates/stratum-controller/src/main.rs:118"]
        R["/readyz image_digests field<br/>crates/stratum-controller/src/api/public.rs:53"]
    end
    ENV --> E --> R
    R --> N["image_digests is null"]
```

**What it shows.** The only writable paths are the state volume and a tmpfs; all capabilities are dropped and privilege escalation is disabled. The daemon reports image digests only when the environment supplies them as a JSON object, and the compose project supplies none.

**Why it is this way.** E1.13 allows `null` "when the environment supplies none" (`docs/expectations/step-1.md:55`). ADR D08 wants readiness to report deployed digests (`docs/design/ADR.md:14`); the image cannot know its own digest at build time, so the value has to come from whoever starts the container.

**Tension (ADR D08 vs compose):** ADR D08 has readiness "reporting deployed digests and config hash" (`docs/design/ADR.md:14`), while the shipped compose project leaves `STRATUM_IMAGE_DIGESTS` unset (`deploy/compose.yml:11`), so `/readyz` always reports `image_digests: null` in this deployment (`crates/stratum-controller/src/main.rs:123`).

**Invariant:** a malformed `STRATUM_IMAGE_DIGESTS` refuses the start rather than reporting a wrong value (`crates/stratum-controller/src/main.rs:120`, `crates/stratum-controller/src/main.rs:138`).

## DEP-01.5 The operator path through the container

```mermaid
sequenceDiagram
    autonumber
    participant OP as operator on the host
    participant CMP as compose<br/>deploy/compose.yml:10
    participant ND as stratumd serve<br/>crates/stratum-controller/src/main.rs:137
    participant VOL as state volume<br/>deploy/compose.yml:22
    OP->>CMP: up with build, then read the log
    CMP->>ND: start the default command (deploy/Dockerfile:58)
    ND->>VOL: boot, write the bootstrap token file (crates/stratum-controller/src/boot.rs:154)
    ND-->>OP: listening on the address, node DID (crates/stratum-controller/src/main.rs:155)
    OP->>VOL: copy the token file out under umask 077 (deploy/README.md:28)
    OP->>ND: stratum setup with the token file and expect-node (deploy/README.md:30)
    OP->>ND: config apply backup.age_recipients, then backup (deploy/README.md:41)
    ND->>VOL: backup directory inside the volume (crates/stratum-node-config/src/schema.rs:471)
    OP->>VOL: offline restore in a container with no network (deploy/README.md:53)
```

**What it shows.** The documented run book: start, read the node DID from the log, copy the bootstrap token out of the volume, claim with the DID pinned, configure a post-quantum recipient, back up, and restore offline in a separate container with no network.

**Why it is this way.** ADR D02 requires every HP deployment to be set up through the setup page or `stratum`, never a hand-edited `stratum.toml` (`docs/design/ADR.md:8`), and E1.18 repeats it (`docs/expectations/step-1.md:60`). The log line exists so the operator can pin the node (`docs/expectations/step-1.md:110`).

**Tension (contract vs deploy):** `--expect-node` is the deployment's only defence against an impostor on the port, but the contract records that Step 1 has no TLS and the pin trusts an unsigned `/readyz` (`docs/expectations/step-1.md:107`); the guide presents the pinned `setup` without that limit (`deploy/README.md:30`).

