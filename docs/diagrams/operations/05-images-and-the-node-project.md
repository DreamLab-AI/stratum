---
id: OP-05
title: Images and the node project
area: operations
governing: [deploy/README.md, docs/design/ADR.md, docs/design/extensions.md]
adrs: [D01, D08, D21]
sources:
  - deploy/README.md
  - deploy/host/stratum-host.sh
  - deploy/Dockerfile
  - deploy/Dockerfile.workspace
  - deploy/Dockerfile.workspace.harnesses
  - deploy/Dockerfile.workspace.workhorse
  - deploy/Dockerfile.workhorse.toolchain
  - deploy/compose.yml
  - deploy/tenant-compose.yml
  - deploy/tenant-compose.defaults.yml
  - deploy/tenant-compose.egress.yml
  - deploy/tenant-compose.workspace.yml
  - deploy/refresh-lock.sh
  - deploy/registry-workspace.sh
  - deploy/workspace-bundle.sh
  - deploy/cargo-auditable.sha256
  - deploy/solid-pod-rs-server.sha256
  - deploy/stratum-node-cli.sha256
verified_commit: 7a5c78f5f20c13357775017866943f16e854e03a
---

## For developers

The node ships as one Dockerfile with one build stage per image and two Compose projects. `deploy/Dockerfile` has a shared Rust builder (`tools`), a `workspace` stage that compiles the repository's own crates, a `client` stage that builds `stratum-node-cli` from crates.io, a `podserver` stage that builds `solid-pod-rs-server` from crates.io, and one distroless runtime stage per image (`node`, `signer`, `gate`, `pod`, `pod-proxy`, `runner`, and the job and sidecar images) (`deploy/Dockerfile:97`). The node project, `deploy/compose.yml`, runs `node`, `signer`, `gate`, `proxy` and `pod` on the node's Docker daemon, plus four profile-gated one-off services (`restore`, `signer-recipients`, `keymove`, `purge`). The tenant project, `deploy/tenant-compose.yml`, runs one service, `runner`, on the tenant's own rootless daemon.

Every external input is pinned: both base images and the BuildKit frontend by digest, and each crates.io archive by a committed SHA-256 that is checked before anything in the archive runs. `deploy/refresh-lock.sh` regenerates the lock file and the client's checksum after a version bump. Who runs the project, and the host scripts around it, is OP-06; the guided flow that builds the images is OP-04.

## For the business

A Stratum node is a small set of programs, each in its own sealed container with no more access than it needs: the node's controller, a signing service with no network, the gate that members connect through, the member-data store, and a proxy for application requests. Each is built from a pinned recipe so that two builds of the same release give the same programs, and a downloaded component is checked against a recorded fingerprint before it is used.

Only the gate's and the administrator's ports are exposed, and only on the machine itself. The programs cannot reach one another except along the few private channels that are listed on purpose. Running members' jobs is done by a separate component on a separate account's container engine, so the node's own engine never starts a job.

## OP-05.1 Image build stages

```mermaid
flowchart TB
    BASE["rust base image, pinned by digest<br/>Dockerfile:56"]
    TOOLS["tools: toolchain, readelf, cargo-auditable<br/>archive checked against its pin<br/>Dockerfile:73"]
    WS["workspace: internal crates built with --locked<br/>lock file hash recorded for readyz<br/>Dockerfile:136"]
    CL["client: stratum-node-cli from crates.io,<br/>archive checked against its pin<br/>Dockerfile:192"]
    PS["podserver: solid-pod-rs-server from crates.io,<br/>archive checked before it is unpacked<br/>Dockerfile:207"]
    SEC["every binary must carry the dependency section,<br/>else the build fails<br/>Dockerfile:88"]
    DIST["distroless runtime base, pinned by digest, user 65532<br/>Dockerfile:217"]
    RT["runtime targets: node, signer, gate, pod, pod-proxy,<br/>runner, report, probe, relay, egress, memory<br/>Dockerfile:376"]
    BASE --> TOOLS
    TOOLS --> WS
    TOOLS --> CL
    TOOLS --> PS
    WS --> SEC
    SEC --> DIST
    CL --> DIST
    PS --> DIST
    DIST --> RT
```

**What it shows.** How a source tree becomes an image. All Rust work happens in one pinned builder. The repository's crates, the published client and the published pod server are built in separate stages, then copied into a distroless runtime stage that runs as an unprivileged user. A binary without the `cargo-auditable` section fails the build.

**Why it is this way.** D01 ships a modular Rust workspace consuming pinned dependencies, and the `Dockerfile` header says the same of the images: crates.io inputs are pinned by checksum and the archive is checked before any of its build scripts run (`deploy/Dockerfile:67`). The build fails if a silent fallback to a plain build would drop the dependency list (`deploy/Dockerfile:81`).

**Invariant:** the workspace version must equal the `STRATUM_VERSION` argument, or the image build stops (`deploy/Dockerfile:126`).

**Invariant:** no runtime stage declares a `VOLUME` except `node`, because Docker would give every declared volume an anonymous writable one, and the runner refuses an image that declares one (`deploy/Dockerfile:24`, `deploy/Dockerfile:392`).

## OP-05.2 Node project services

```mermaid
flowchart TB
    subgraph LONG["Long-running"]
        NODE["node: stratumd serve, loopback port 7460<br/>compose.yml:63"]
        SIGNER["signer: no network<br/>compose.yml:135"]
        GATE["gate: member port 7461<br/>compose.yml:168"]
        PROXY["proxy: on proxy-gate only<br/>compose.yml:213"]
        POD["pod: no published port<br/>compose.yml:243"]
    end
    subgraph ONCE["Profile-gated, one-off, no network"]
        RESTORE["restore<br/>compose.yml:279"]
        SREC["signer-recipients<br/>compose.yml:319"]
        KEYMOVE["keymove<br/>compose.yml:342"]
        PURGE["purge<br/>compose.yml:371"]
    end
    HARD["every service: user 65532, read-only root,<br/>all capabilities dropped, no-new-privileges, tmpfs tmp<br/>compose.yml:52"]
    NOEDGE["no depends_on: each process waits for what it needs<br/>compose.yml:30"]
    HARD --> NODE
    HARD --> SIGNER
    HARD --> GATE
    HARD --> PROXY
    HARD --> POD
    NOEDGE --> NODE
```

**What it shows.** The nine services of the node project and what they share. The five long-running services are hardened identically through a Compose anchor, and the four one-off services run once with no network behind a profile.

**Why it is this way.** There is no `depends_on` on purpose: Compose may stop or restart a dependent together with the service it depends on, and the node must stay up, degraded, while the signer is down (header comment at `deploy/compose.yml:30`). The controller itself waits for the signer and restarts until it answers (`deploy/compose.yml:33`). Ports are published only on `127.0.0.1` and the prefix must not be changed (`deploy/compose.yml:99`, `deploy/compose.yml:194`).

**Invariant:** the signer, `keymove`, `signer-recipients`, `restore` and `purge` have no network at all (`deploy/compose.yml:143`, `deploy/compose.yml:289`, `deploy/compose.yml:329`, `deploy/compose.yml:352`, `deploy/compose.yml:381`).

**Invariant:** the administrator listener binds only the alias that exists on `node-edge`, not every network the node joins, so the pod server on `node-pod` cannot reach it (`deploy/compose.yml:84`, `deploy/compose.yml:85`).

## OP-05.3 Volumes and mounts

```mermaid
flowchart TB
    subgraph VOLS["Named volumes"]
        V1["state: store, backups<br/>compose.yml:399"]
        V2["keys: keystore version 2<br/>compose.yml:403"]
        V3["secrets: signer only<br/>compose.yml:404"]
        V4["run: tenant.sock and gate.sock<br/>compose.yml:400"]
        V5["control: canonical origin, admin key<br/>compose.yml:401"]
        V6["pods: pod data<br/>compose.yml:402"]
        V7["signer-admin, signer-app, proxy-run: sockets<br/>compose.yml:405"]
    end
    subgraph BINDS["Host binds, create_host_path false"]
        B1["runner bridge: node read-only,<br/>runner read-write<br/>compose.yml:121"]
        B2["lease bridge: proxy read-write<br/>compose.yml:239"]
    end
    NODE["node mounts state, run, control, signer-admin read-only,<br/>pods read-only, proxy-run<br/>compose.yml:105"]
    RULE["a missing bind directory stops the container<br/>instead of being created empty<br/>compose.yml:25"]
    NODE --> V1
    NODE --> V4
    NODE --> V5
    NODE --> V6
    NODE --> B1
    RULE --> B1
    RULE --> B2
```

**What it shows.** The volumes the project creates and the two host directories it binds. The node holds the state, run and control volumes, sees pod data read-only (only `restore` writes it) and the signer's admin socket read-only, and mounts the runner bridge read-only.

**Why it is this way.** The signer is the only service that mounts the `keys` and `secrets` volumes, so the controller never holds key bytes (matching ND-06). The pod data is read-only for the node because it reads it to back it up and to measure free space (`deploy/compose.yml:113`). A backup beside the state it protects is not one, and the comment says to copy backups off the volume (`deploy/compose.yml:104`).

The host script's item 6 creates the lease bridge with its owner and ACLs (`deploy/host/stratum-host.sh:1655-1660`); the proxy makes each `<lease>/` 0750 and its socket 0660 (`deploy/compose.yml:233-234`).

## OP-05.4 Tenant project

```mermaid
flowchart TB
    TP["project stratum-tenant on the tenant daemon<br/>tenant-compose.yml:42"]
    RUN["runner: user 0:0, read-only root,<br/>capabilities dropped, no network<br/>tenant-compose.yml:59"]
    B1["tenant daemon socket<br/>tenant-compose.yml:91"]
    B2["runner bridge: runner.sock made here<br/>tenant-compose.yml:97"]
    B3["tenant cgroup slice, read-only<br/>tenant-compose.yml:104"]
    CEIL["ceilings default to the contract's<br/>cpus, memory, pids, tmp bytes<br/>tenant-compose.yml:78"]
    subgraph OVERRIDES["Additive overrides"]
        O1["workspace: workspace root and slot names<br/>tenant-compose.workspace.yml:1"]
        O2["egress: the egress bridge<br/>tenant-compose.egress.yml:1"]
        O3["defaults: gateway, sidecar, skills, floor, bindings<br/>tenant-compose.defaults.yml:1"]
    end
    TP --> RUN
    RUN --> B1
    RUN --> B2
    RUN --> B3
    RUN --> CEIL
    OVERRIDES --> RUN
```

**What it shows.** The tenant project is one service, the runner, plus three of its optional overrides, the ones that add mounts and variables for workspace slots, approved egress and the default workstation additions. Three more overrides exist and are drawn in their own topics: the floor (WS-08), host project directories (WS-09) and the start gate (WK-03). Container UID 0 is the tenant daemon's user on the host, the only identity the daemon's socket admits.

**Why it is this way.** The runner is the only process that talks to the tenant daemon, builds every job container from a fixed profile, and acts only on containers labelled with its node DID (header at `deploy/tenant-compose.yml:7`). It has no network: the controller reaches it over a socket in the runner bridge.

**Tension (Dockerfile user vs Compose user):** the `runner` image stage sets `USER 65532:65532` (`deploy/Dockerfile:288`) and the tenant project overrides it to `0:0` (`deploy/tenant-compose.yml:57-59`), because the tenant daemon's socket admits only its own user; the 65532 user of the node project's shared hardening block (`deploy/compose.yml:52-53`) does not reach the runner, which is in another project.

**Invariant:** each bind is long-form with `create_host_path: false`, so a missing socket, bridge or slice stops the runner (`deploy/tenant-compose.yml:87`).

## OP-05.5 Digest pinning and lock refresh

```mermaid
sequenceDiagram
    participant OPR as operator
    participant RL as refresh-lock.sh<br/>refresh-lock.sh:1
    participant RW as registry-workspace.sh<br/>registry-workspace.sh:1
    participant CR as crates.io
    OPR->>RL: after a version bump and publishing the three crates
    RL->>RL: one STRATUM_VERSION in Dockerfile, equal to Cargo.toml (refresh-lock.sh:34)
    RL->>RL: every Compose tag, README line and example names the version (refresh-lock.sh:42)
    RL->>RW: build the deployment workspace in a temp directory (refresh-lock.sh:83)
    Note over RW: internal crates from this repository,<br/>node-core and node-config from the registry,<br/>registry-workspace.sh:25
    RL->>RL: cargo metadata --locked proves the lock complete (refresh-lock.sh:88)
    RL->>CR: download the client archive (refresh-lock.sh:102)
    RL->>CR: read the checksum in the index (refresh-lock.sh:106)
    RL->>RL: archive hash must equal the index hash (refresh-lock.sh:103)
    RL->>OPR: write Cargo.lock and stratum-node-cli.sha256 together (refresh-lock.sh:115)
```

**What it shows.** The refresh after a release. The script checks that the version appears consistently, builds the deployment workspace the same way the image build does, proves the lock complete with a `--locked` resolution, and records the client's archive hash only after it matches the registry's.

**Why it is this way.** Starting from the repository's own `Cargo.lock` means only what must change does, so the image compiles the dependency versions the tests ran against, where `cargo generate-lockfile` would re-resolve everything to whatever is newest that day (`deploy/refresh-lock.sh:19`). Both outputs are written only when every step has succeeded (`deploy/refresh-lock.sh:25`).

**Invariant:** the image build and the lock file use the same script to assemble the workspace, so the lock always describes what the image compiles (`deploy/registry-workspace.sh:8`).

**Debt:** the version string is repeated in the Dockerfile, the root manifest, every Compose image tag, the README install line, the instance example and the RVF sidecar's own crate version; the refresh script has a check for each and a comment that the sidecar "is bumped by hand" (`deploy/refresh-lock.sh:45`).

## OP-05.6 Mount permissions

```mermaid
flowchart TB
    SRC["workspace stage creates empty mount points<br/>Dockerfile:165"]
    COPYD["COPY of a directory creates the destination 0755<br/>whatever the source mode<br/>Dockerfile:172"]
    FLAG["each runtime stage copies with chown 65532<br/>and chmod 0700<br/>Dockerfile:220"]
    NODEIMG["node image: state, run, control, pods, keys,<br/>signer-admin, signer-app, proxy-run, egress-run<br/>Dockerfile:384"]
    VOLRULE["a new named volume takes ownership and mode<br/>from the first container's directory<br/>Dockerfile:166"]
    KEEP["an existing volume keeps the mode it was first given<br/>Dockerfile:178"]
    NOWRITE["nothing may be created inside a mount point:<br/>restore needs an empty pods and keys directory<br/>Dockerfile:169"]
    SRC --> COPYD --> FLAG --> NODEIMG
    VOLRULE --> FLAG
    FLAG --> KEEP
    SRC --> NOWRITE
```

**What it shows.** How mount-point permissions reach a running volume. A new named volume copies the ownership and mode of the directory in the first image that mounts it, so every image carries its mount points as empty directories owned by 65532, and the copy needs an explicit `--chmod=0700` or the destination takes the default 0755.

**Why it is this way.** This was found by measurement: without the flag every mount point was 0755 (comment at `deploy/Dockerfile:175`), and `--chmod` on `COPY` needs BuildKit, which the pinned `syntax` line selects. An existing volume keeps its first mode, so correcting the image does not correct a volume made earlier.

**Debt:** volumes created from the `0.1.0-alpha.19` images keep mode 0755 until the operator changes them; later images set 0700 on every mount point (`deploy/Dockerfile:220`, `deploy/Dockerfile:236`, `deploy/Dockerfile:254`), and the README gives the manual fix (`deploy/README.md:60`, `deploy/README.md:866`).
