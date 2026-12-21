---
id: ES-01
title: Repository composition
area: estate
governing: [README.md, docs/design/ADR.md, docs/design/extensions.md]
adrs: [D01, D20, D21]
sources:
  - deploy/host/tests/refresh-lock-test.sh
  - deploy/refresh-lock.sh
  - Cargo.toml
  - deny.toml
  - clippy.toml
  - deploy/host/RELEASE_VERSION
  - deploy/Dockerfile
  - deploy/registry-workspace.sh
  - docs/design/ADR.md
  - sidecars/stratum-rvf/Cargo.toml
  - sidecars/stratum-rvf/deny.toml
  - crates/stratum-node-core/Cargo.toml
  - crates/stratum-node-config/Cargo.toml
  - crates/stratum-node-sdk/Cargo.toml
  - crates/stratum-hub/Cargo.toml
  - crates/stratum-controller/Cargo.toml
  - crates/stratum-gate/Cargo.toml
  - crates/stratum-signer/Cargo.toml
  - crates/stratum-work-wire/Cargo.toml
  - crates/stratum-pod-proxy/Cargo.toml
  - crates/stratum-egress/Cargo.toml
  - crates/stratum-federation/Cargo.toml
  - crates/stratum-gateway/Cargo.toml
  - crates/stratum-skills/Cargo.toml
  - crates/stratum-report/Cargo.toml
  - crates/stratum-store/Cargo.toml
  - crates/stratum-runner/Cargo.toml
  - crates/stratum-node-cli/Cargo.toml
  - crates/stratum-deploy/Cargo.toml
  - crates/stratum-memory/Cargo.toml
  - crates/stratum-e2e/Cargo.toml
  - deploy/host/stratum-host.sh
  - deploy/host/tests/stratum-host-test.sh
  - crates/stratum-start-gate/Cargo.toml
  - crates/stratum-fake-docker/Cargo.toml
  - .github/workflows/ci.yml
  - crates/stratum-animate/Cargo.toml
  - crates/stratum-animation/Cargo.toml
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The repository is one Cargo workspace of 32 member crates under `crates/*` (`Cargo.toml:3`), plus one sidecar that is deliberately outside it (`Cargo.toml:6`). Every member inherits one version, edition, licence and lint table from the root, and every sibling dependency is declared once in `[workspace.dependencies]` with an exact `=` pin (`Cargo.toml:20`, `Cargo.toml:22`). This topic maps the layering of the crates, which binary each crate yields and which image carries it, what is published to crates.io, why the RVF sidecar has its own workspace, the lint and supply-chain policy, and how one release number reaches the manifests, the images and the host scripts.

It does not map what each crate does inside; the area topics own that. The ADR that owns the shape is D01 (modular Rust workspace, which crates publish, pinned supply chain), with D20 and D21 extending it for extension boundaries and builds (`docs/design/ADR.md:25`).

## For the business

The product ships as one codebase that builds a small set of programmes, each in its own sealed container image. The pieces that outside parties need (the shared data types, the configuration format and the command-line client) are published for anyone to install. The server pieces stay private to the project. One release number is stamped on all of them, so an operator can tell at a glance whether everything on a machine belongs to the same release. A separate export tool lives in its own area because it brings a licence and a security advisory that the main project's rules do not accept.

## ES-01.1 Crate layering from core types to binaries

```mermaid
flowchart TB
    subgraph L0["Layer 0: no internal dependency"]
        CORE["stratum-node-core<br/>crates/stratum-node-core/Cargo.toml:2"]
        LOCK["stratum-instance-lock<br/>Cargo.toml:27"]
        IND["stratum-pod-launch, stratum-floor,<br/>stratum-hub, stratum-skills,<br/>stratum-sessions, stratum-recall"]
        ANM["stratum-animation<br/>Cargo.toml:21"]
        SGT["stratum-start-gate<br/>crates/stratum-start-gate/Cargo.toml:2"]
    end
    subgraph L1["Layer 1: on node-core"]
        CFG["stratum-node-config<br/>crates/stratum-node-config/Cargo.toml:35"]
        SIG["stratum-signer<br/>crates/stratum-signer/Cargo.toml:32"]
        WW["stratum-work-wire<br/>crates/stratum-work-wire/Cargo.toml:26"]
        FED["stratum-federation<br/>crates/stratum-federation/Cargo.toml:25"]
        WC["stratum-web-core<br/>Cargo.toml:32"]
        ANI["stratum-animate<br/>crates/stratum-animate/Cargo.toml:17"]
        TEL["stratum-telemetry"]
        FDK["stratum-fake-docker<br/>crates/stratum-fake-docker/Cargo.toml:25"]
    end
    subgraph L2["Layer 2: on layer 1"]
        STORE["stratum-store, workspace pin<br/>Cargo.toml:24"]
        GATE["stratum-gate<br/>crates/stratum-gate/Cargo.toml:28"]
        RUN["stratum-runner<br/>crates/stratum-runner/Cargo.toml:55"]
        MEM["stratum-memory<br/>crates/stratum-memory/Cargo.toml:20"]
        CLI["stratum-node-cli<br/>crates/stratum-node-cli/Cargo.toml:39"]
        SDK["stratum-node-sdk<br/>crates/stratum-node-sdk/Cargo.toml:19"]
        EGR["stratum-egress<br/>crates/stratum-egress/Cargo.toml:29"]
        WEB["stratum-web<br/>wasm32 front page"]
    end
    subgraph L3["Layer 3: daemons that compose"]
        CTRL["stratum-controller, binary stratumd<br/>crates/stratum-controller/Cargo.toml:31"]
        PP["stratum-pod-proxy<br/>crates/stratum-pod-proxy/Cargo.toml:19"]
        GW["stratum-gateway<br/>crates/stratum-gateway/Cargo.toml:44"]
        REP["stratum-report<br/>from node-sdk"]
        DEP["stratum-deploy, also node-cli by path<br/>crates/stratum-deploy/Cargo.toml:35"]
        E2E["stratum-e2e, tests only<br/>crates/stratum-e2e/Cargo.toml:28"]
    end
    CORE --> CFG
    CORE --> SIG
    CORE --> WW
    CORE --> FED
    CORE --> WC
    CORE --> TEL
    ANM --> ANI
    SGT --> FDK
    WW --> SDK
    WW --> EGR
    LOCK --> EGR
    WC --> WEB
    STORE --> CTRL
    SIG --> CTRL
    FED --> CTRL
    WW --> PP
    SIG --> PP
    EGR --> GW
    LOCK --> GW
    SDK --> REP
    CORE --> STORE
    CORE --> GATE
    CORE --> CTRL
    CORE --> PP
    CORE --> EGR
    CFG --> CTRL
    WW --> CTRL
    CFG -.->|dev only| STORE
    GATE --> PP
    GATE -.->|tests only| CTRL
    CORE --> RUN
    WW --> RUN
    LOCK --> MEM
    CORE --> CLI
    CFG --> CLI
    CORE --> DEP
    CFG --> DEP
    STORE --> DEP
    CLI --> DEP
    GATE -.-> E2E
    RUN -.->|dev only| E2E
```

**What it shows.** Dependencies run strictly downwards from `stratum-node-core`, which declares no sibling; the dotted edges are dev-dependencies (`crates/stratum-store/Cargo.toml:29`, `crates/stratum-controller/Cargo.toml:52`, `crates/stratum-e2e/Cargo.toml:28`, `crates/stratum-e2e/Cargo.toml:32`). `stratum-controller` composes six siblings (`crates/stratum-controller/Cargo.toml:31-36`), and the pod proxy takes the gate, signer and wire crates (`crates/stratum-pod-proxy/Cargo.toml:19-22`). The gate itself depends only on node-core (`crates/stratum-gate/Cargo.toml:28`), and the controller takes it for tests alone (`crates/stratum-controller/Cargo.toml:52`). Ten crates have no sibling dependency at all: node-core, instance-lock, pod-launch, floor, hub, skills, sessions, recall, animation and start-gate; `stratum-animate` takes only `stratum-animation` (`crates/stratum-animate/Cargo.toml:17`). The fake Docker engine is no longer one of them: it takes `stratum-start-gate` by path so that a held container runs the real gate logic (`crates/stratum-fake-docker/Cargo.toml:25`).

**Why it is this way.** D01 says to split a module when custody, scaling or release ownership warrants it (`docs/design/ADR.md:25`). The gate, signer and store are separate crates because they run as separate processes with separate keys and volumes.

**Invariant:** every sibling in the workspace table is pinned with `=` (`Cargo.toml:21-32`), so two crates that take a sibling through the table cannot resolve to different versions of it. One crate bypasses the table: `stratum-deploy` takes `stratum-node-cli` by path (`crates/stratum-deploy/Cargo.toml:35`), which `deny.toml:43-44` allows for unpublished crates.

## ES-01.2 Binary, crate and image

```mermaid
flowchart TB
    subgraph CR["Crate and its binary"]
        B1["stratum-controller: stratumd<br/>crates/stratum-controller/Cargo.toml:14"]
        B2["stratum-signer: stratum-signer<br/>crates/stratum-signer/Cargo.toml:14"]
        B3["stratum-gate: stratum-gate<br/>crates/stratum-gate/Cargo.toml:14"]
        B4["stratum-node-cli: binary stratum, from crates.io<br/>deploy/registry-workspace.sh:4"]
        B5["stratum-egress: four binaries<br/>crates/stratum-egress/Cargo.toml:46"]
        B6["stratum-federation: stratum-relay<br/>crates/stratum-federation/Cargo.toml:36"]
    end
    subgraph IM["Image target in deploy/Dockerfile"]
        I1["node<br/>deploy/Dockerfile:376"]
        I2["signer<br/>deploy/Dockerfile:251"]
        I3["gate<br/>deploy/Dockerfile:217"]
        I4["relay<br/>deploy/Dockerfile:328"]
        I5["egress<br/>deploy/Dockerfile:339"]
        I6["egress-jobs<br/>deploy/Dockerfile:350"]
    end
    CLI["client stage, from crates.io<br/>deploy/Dockerfile:187"]
    WS["workspace stage, builds the rest<br/>deploy/Dockerfile:97"]
    B1 --> WS
    B2 --> WS
    B3 --> WS
    B6 --> WS
    B5 --> WS
    B4 --> CLI
    WS --> I1
    CLI --> I1
    WS --> I2
    WS --> I3
    WS --> I4
    WS --> I5
    WS --> I6
```

**What it shows.** Two build stages feed the runtime images. The `workspace` stage compiles the daemons from this repository, and the `client` stage fetches `stratum-node-cli` from crates.io by version and builds it with the lock file it ships (`deploy/Dockerfile:190-195`). The node image then holds `stratumd`, `stratum-signer` and the `stratum` client together (`deploy/Dockerfile:378-380`). The pod, pod-proxy, runner, report, probe and memory targets follow the same pattern from the same `workspace` stage (`deploy/Dockerfile:232`, `deploy/Dockerfile:268`, `deploy/Dockerfile:284`, `deploy/Dockerfile:296`, `deploy/Dockerfile:318`, `deploy/Dockerfile:364`).

**Why it is this way.** D01 requires multi-stage builds, digest-pinned bases and no floating package installs (`docs/design/ADR.md:25`). The `node` target is last so a build with no `--target` yields the node image (`deploy/Dockerfile:373`).

**Debt:** `stratum-hub`, `stratum-floor`, `stratum-skills`, `stratum-telemetry`, `stratum-web`, `stratum-start-gate`, `stratum-recall`, `stratum-animate` and `stratum-animation` build no image target in this Dockerfile and are absent from the list of crates the image workspace copies (`deploy/registry-workspace.sh:25`; the start gate is a static launcher that `crates/stratum-start-gate/Cargo.toml:3` says is built for scratch and distroless images); they ship by other routes, covered in the topics for those crates.

## ES-01.3 Published and unpublished crates

```mermaid
flowchart TB
    D01["D01 names the published set<br/>docs/design/ADR.md:25"]
    subgraph PUB["No publish = false line"]
        P1["stratum-node-core<br/>crates/stratum-node-core/Cargo.toml:2"]
        P2["stratum-node-config<br/>crates/stratum-node-config/Cargo.toml:2"]
        P3["stratum-node-cli, fetched from crates.io by version<br/>deploy/Dockerfile:190"]
        P4["stratum-hub, with docs.rs and keywords<br/>crates/stratum-hub/Cargo.toml:7"]
        P5["stratum-animation, workspace pin<br/>Cargo.toml:21"]
    end
    subgraph PRV["publish = false"]
        N1["stratum-node-sdk<br/>crates/stratum-node-sdk/Cargo.toml:4"]
        N2["stratum-controller<br/>crates/stratum-controller/Cargo.toml:4"]
        N3["stratum-signer<br/>crates/stratum-signer/Cargo.toml:4"]
        N4["stratum-store, an internal crate<br/>deploy/registry-workspace.sh:23"]
    end
    IMG["image build takes node-core and node-config<br/>from the registry<br/>deploy/registry-workspace.sh:27"]
    D01 --> PUB
    D01 --> PRV
    P1 --> IMG
    P2 --> IMG
```

**What it shows.** Node-core, node-config and node-cli are the crates the image build takes from crates.io (`deploy/registry-workspace.sh:3-5`, `deploy/Dockerfile:29-32`), and neither the hub's manifest nor `stratum-animation`'s has a `publish = false` line (`crates/stratum-animation/Cargo.toml:1-10`). The daemons and the SDK carry `publish = false`, and the image build names the store among the unpublished internal crates (`deploy/registry-workspace.sh:23-25`). The image build takes node-core and node-config from crates.io rather than from their directories, so the image compiles the released bytes of the libraries (`deploy/registry-workspace.sh:27`).

**Why it is this way.** D01 publishes the public contract and client crates under the `stratum-node-*` prefix and keeps server crates private (`docs/design/ADR.md:25`).

**Drift:** D01 lists `stratum-node-sdk` among the crates to publish (`docs/design/ADR.md:25`), but its manifest says `publish = false` (`crates/stratum-node-sdk/Cargo.toml:4`).

**Drift:** D01 does not name `stratum-hub` among the published crates (`docs/design/ADR.md:25`), yet its manifest carries registry metadata and a docs.rs link and no `publish = false` (`crates/stratum-hub/Cargo.toml:4-8`).

**Drift:** D01 does not name `stratum-animation` either (`docs/design/ADR.md:25`), while its manifest has no `publish = false` and the root pins it in the workspace table like the published libraries (`Cargo.toml:21`).

**Open:** whether the SDK is meant to stay private, since `stratum-report` depends on it (`crates/stratum-report/Cargo.toml:24`) and the report image builds from it (`deploy/registry-workspace.sh:25`).

## ES-01.4 The sidecar workspace excluded from the root

```mermaid
flowchart TB
    ROOT["root workspace<br/>members crates/*<br/>Cargo.toml:3"]
    EXC["exclude sidecars/stratum-rvf<br/>Cargo.toml:6"]
    SIDE["sidecar manifest with its own workspace table<br/>sidecars/stratum-rvf/Cargo.toml:17"]
    POL["sidecar deny.toml, a narrower copy of the root policy<br/>sidecars/stratum-rvf/deny.toml:13"]
    ADV["ignore entry RUSTSEC-2026-0620<br/>sidecars/stratum-rvf/deny.toml:28"]
    REV["review by 2027-03-10<br/>sidecars/stratum-rvf/deny.toml:26"]
    NOPUB["publish = false<br/>sidecars/stratum-rvf/Cargo.toml:12"]
    ROOT --> EXC --> SIDE
    SIDE --> POL --> ADV --> REV
    SIDE --> NOPUB
```

**What it shows.** The root excludes the sidecar from its members. The sidecar declares an empty `[workspace]` of its own, so it has its own lock file and policy. Its policy file states that it is the root policy with two narrow exceptions, each with a reason and a review date.

**Why it is this way.** The sidecar's manifest says the RVF crates bring a licence and an advisory the root policy does not accept, so the code, lock file and policy live apart (`sidecars/stratum-rvf/Cargo.toml:14-17`). The root exclusion carries the same reason (`Cargo.toml:4-6`).

The sidecar's advisory exception carries a review date, 2027-03-10, in a comment (`sidecars/stratum-rvf/deny.toml:26`); CI fails once that date passes (`.github/workflows/ci.yml:165-181`).

## ES-01.5 Workspace lint and supply-chain policy

```mermaid
flowchart TB
    subgraph LINT["Root lint table"]
        U["unsafe_code = deny<br/>Cargo.toml:122"]
        DOC["missing_docs = warn<br/>Cargo.toml:125"]
        PED["clippy pedantic = warn<br/>Cargo.toml:131"]
        UNW["unwrap_used warn, expect_used allow<br/>Cargo.toml:132"]
        CAST["as_conversions = warn<br/>Cargo.toml:151"]
        CT["clippy.toml: max-fn-params-bools 0<br/>clippy.toml:7"]
    end
    subgraph OPT["Release profile"]
        REL["lto thin, strip symbols, panic abort<br/>Cargo.toml:160"]
    end
    subgraph DENY["deny.toml"]
        ADVY["advisories: yanked = deny<br/>deny.toml:8"]
        LIC["licences: permissive list plus AGPL-3.0-only<br/>deny.toml:19"]
        BAN["bans: wildcards = deny, multiple versions warn<br/>deny.toml:41"]
        SRC["sources: only the crates.io index<br/>deny.toml:47"]
        IGN["ignore: one entry, review by 2027-03-12<br/>deny.toml:9"]
    end
    MEM["each crate opts in with a lints table<br/>crates/stratum-node-core/Cargo.toml:42"]
    CI["CI job supply-chain<br/>.github/workflows/ci.yml:155"]
    MEM --> LINT
    LINT --> CI
    DENY --> CI
```

**What it shows.** Lints come from one root table and each crate opts in with its own `[lints]` table (`crates/stratum-node-core/Cargo.toml:42`). The supply-chain policy is a cargo-deny file that denies yanked releases, wildcard versions, unknown registries and unknown git sources, and keeps one advisory ignore.

**Why it is this way.** D01 requires `unsafe_code = "deny"`, `lto = "thin"` and `strip = "symbols"` (`docs/design/ADR.md:25`), and the root manifest sets all three (`Cargo.toml:122`, `Cargo.toml:160`, `Cargo.toml:162`).

`expect_used` is allowed workspace-wide (`Cargo.toml:133`) while `unwrap_used` is a warning (`Cargo.toml:132`), so a panic by `expect` passes where one by `unwrap` is flagged.

**Debt:** `multiple-versions` is only a warning (`deny.toml:41`), so duplicate dependency versions do not fail the supply-chain job. The one advisory ignore, basic-toml through the `age` crate, carries a review date (`deny.toml:14`) that CI enforces (`.github/workflows/ci.yml:165-181`).

## ES-01.6 Release version flow

```mermaid
flowchart TB
    V["workspace version 0.1.0-alpha.30<br/>Cargo.toml:9"]
    PINS["sibling pins =0.1.0-alpha.30<br/>Cargo.toml:21"]
    RVF["sidecar repeats the version by hand<br/>sidecars/stratum-rvf/Cargo.toml:3"]
    ARG["Dockerfile default STRATUM_VERSION<br/>deploy/Dockerfile:49"]
    CHK["build fails if Cargo.toml differs<br/>deploy/Dockerfile:126"]
    CLI["client crate fetched by that version<br/>deploy/Dockerfile:190"]
    HOST["host RELEASE_VERSION file<br/>deploy/host/RELEASE_VERSION:1"]
    RDY["relay must report that version<br/>deploy/host/stratum-host.sh:64"]
    GUARD["host test: file equals workspace version<br/>deploy/host/tests/stratum-host-test.sh:941"]
    V --> PINS
    V --> CHK
    ARG --> CHK
    ARG --> CLI
    HOST --> RDY
    V --> GUARD
    HOST --> GUARD
```

**What it shows.** The version lives in the root manifest and is repeated by hand in the sibling pins, the sidecar manifest, the Dockerfile default and the host release file. The image build refuses to run when the root manifest does not carry the version it was given (`deploy/Dockerfile:126`), and the client is fetched by that same version (`deploy/Dockerfile:190`). The host script reads a one-line release file to know which version the relay must report (`deploy/host/stratum-host.sh:64`).

**Why it is this way.** Pre-release versions are not semver-compatible with one another, so siblings are pinned exactly (`Cargo.toml:18-20`). The release file sits beside the host script so a host with no repository can still check a relay (`deploy/host/stratum-host.sh:65`).

**Debt:** the sidecar's version is bumped by hand (`sidecars/stratum-rvf/Cargo.toml:3`). Only the release script catches a missed bump: `deploy/refresh-lock.sh:71-74` refuses to run while the sidecar names another version (tested at `deploy/host/tests/refresh-lock-test.sh:61`).

The guard is a host-test case (`deploy/host/tests/stratum-host-test.sh:941`) that CI runs in its host-script job (`.github/workflows/ci.yml:120`).
