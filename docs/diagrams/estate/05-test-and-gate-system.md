---
id: ES-05
title: Test and gate system
area: estate
governing: [docs/expectations/step-3b.md, docs/design/PRD.md, docs/design/ADR.md]
adrs: [D06, D08]
sources:
  - .github/workflows/ci.yml
  - crates/stratum-e2e/src/lib.rs
  - crates/stratum-e2e/Cargo.toml
  - crates/stratum-e2e/tests/e2e/main.rs
  - crates/stratum-e2e/tests/e2e/support/binaries.rs
  - crates/stratum-fake-docker/src/lib.rs
  - crates/stratum-fake-docker/src/engine.rs
  - crates/stratum-fake-docker/src/docker.rs
  - crates/stratum-fake-docker/src/control.rs
  - crates/stratum-fake-docker/Cargo.toml
  - crates/stratum-gate/Cargo.toml
  - deploy/host/tests/stratum-host-test.sh
  - docs/expectations/step-3b.md
  - docs/design/ADR.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

Quality is decided by one workflow of eight independent jobs plus an arm64 pair, by an end-to-end suite that starts the real binaries, by a fake Docker engine that lets the runner's requests be checked without a daemon, and by shell tests that stub the host. This topic maps what each layer proves, what it cannot prove, and which claims are accepted only on a host run.

The suite is the answer to the expectation contracts under `docs/expectations/`, and D06 and D08 are the records behind recovery and operations that the tests lean on (`docs/design/ADR.md:30`, `docs/design/ADR.md:32`). The topic owns `crates/stratum-e2e` and `crates/stratum-fake-docker`. The runner, the node CLI and the store appear in prose only.

## For the business

Every change runs through the same gate before it can be released. The gate checks formatting, warnings, tests, documentation, the minimum supported compiler, the licence and security rules for every dependency, the installer scripts, the workflow files themselves and the front-page bundle shipped to browsers. A second machine type repeats the build and tests on a different processor architecture. Some claims cannot be proved by the gate because they need a real server with real accounts, so the project marks them as accepted only after a run on the host, and says so in its records.

## ES-05.1 The CI job graph

```mermaid
flowchart TB
    TRG["push to main, pull request, manual run<br/>.github/workflows/ci.yml:2"]
    CON["new push replaces a pull request run, main never cancelled<br/>.github/workflows/ci.yml:11"]
    subgraph PAR["Independent jobs, no needs"]
        CHK["check: fmt, clippy, test, doc<br/>.github/workflows/ci.yml:42"]
        MSRV["msrv: declared rust-version<br/>.github/workflows/ci.yml:49"]
        MAC["macos-client: node-cli lib tests, switched off<br/>.github/workflows/ci.yml:70"]
        WEB["web-dist: rebuild bundle, git diff must be empty<br/>.github/workflows/ci.yml:101"]
        DEP["deploy-scripts: shellcheck and host tests<br/>.github/workflows/ci.yml:119"]
        WFL["workflow-lint: actionlint and zizmor<br/>.github/workflows/ci.yml:151"]
        SUP["supply-chain: cargo-deny on the root<br/>.github/workflows/ci.yml:161"]
        RVF["rvf-sidecar: own fmt, clippy, test, doc, deny<br/>.github/workflows/ci.yml:203"]
    end
    ARM["arm-scope: decide whether arm64 runs<br/>.github/workflows/ci.yml:242"]
    A64["aarch64: workspace tests, host tests, image builds<br/>.github/workflows/ci.yml:270"]
    TRG --> CON
    CON --> PAR
    CON --> ARM
    ARM -->|needs, run == true| A64
```

**What it shows.** Eight jobs have no ordering and run side by side. The ninth, `arm-scope`, decides whether the arm64 job runs: always on a push to main or a manual run, and on a pull request only when the diff touches deploy files, the runner, deploy or egress crates, the lock file, the toolchain file or the workflow directory (`.github/workflows/ci.yml:263-266`). The `check` job sets `STRATUM_TEST_POD_SERVER` to the installed pod server, because the end-to-end suite fails without it (`.github/workflows/ci.yml:41`).

**Why it is this way.** The arm64 job does not repeat the architecture-neutral jobs, and `web-dist` stays x86-64 only because its optimiser is pinned as an x86-64 tarball (`.github/workflows/ci.yml:228-232`). Every merge to main is tested on arm64 before a release is tagged (`.github/workflows/ci.yml:238-241`).

**Invariant:** the workflow runs with read-only repository permissions (`.github/workflows/ci.yml:8-9`), and a docs warning fails the `check` job because `RUSTDOCFLAGS` is set to deny warnings (`.github/workflows/ci.yml:17`).

**Debt:** the `aarch64` job repeats the `check` job's steps by hand rather than reusing them (`.github/workflows/ci.yml:298-303`, `.github/workflows/ci.yml:41-46`), so a step added to one must be copied to the other.

## ES-05.2 Test layers by crate

```mermaid
flowchart TB
    subgraph UNIT["In-crate tests, run by cargo test workspace"]
        U1["unit tests beside the code<br/>crates/stratum-fake-docker/src/engine.rs:1246"]
        U2["integration target real_pod against the real pod server<br/>crates/stratum-gate/Cargo.toml:18"]
    end
    subgraph E2E["End-to-end suite, one named target"]
        E1["target e2e, fails rather than skips without the pod server<br/>crates/stratum-e2e/Cargo.toml:16"]
        E2["builds the real binaries per test process<br/>crates/stratum-e2e/tests/e2e/support/binaries.rs:236"]
    end
    subgraph SHELL["Shell tests under deploy/host/tests"]
        S1["host script cases, stubbed, no root<br/>deploy/host/tests/stratum-host-test.sh:1"]
        S2["instance, node-daemon, memory, lock-refresh and bundle tests<br/>.github/workflows/ci.yml:119-125"]
    end
    subgraph BLD["Build reproducibility"]
        B1["committed wasm bundle equals the source's<br/>.github/workflows/ci.yml:101"]
        B2["sidecar build did not set the nightly cfg<br/>.github/workflows/ci.yml:217"]
    end
    CHK["cargo test workspace, locked<br/>.github/workflows/ci.yml:45"]
    CHK --> U1
    CHK --> U2
    CHK --> E1 --> E2
    DEP["deploy-scripts job<br/>.github/workflows/ci.yml:108"] --> S1
    DEP --> S2
```

**What it shows.** Unit tests sit beside the code they test, integration targets sit under each crate's `tests/`, and the end-to-end crate is one named target so the whole suite is one command. The shell tests run in their own job. Two checks are not tests but reproducibility proofs: the committed browser bundle must equal a fresh build, and the sidecar build output must not carry the nightly flag that its advisory exception relies on (`.github/workflows/ci.yml:208-217`).

**Why it is this way.** The bundle is committed so a server build needs no wasm toolchain, and it runs in members' browsers with a signing extension behind it, so CI rebuilds it and fails on any difference (`.github/workflows/ci.yml:69-74`).

**Invariant:** the end-to-end target fails and does not skip when the pod server variable is unset (`crates/stratum-e2e/tests/e2e/support/binaries.rs:32-45`).

## ES-05.3 End-to-end harness processes

```mermaid
flowchart TB
    subgraph T["One test, its own temporary directories and loopback ports"]
        POD["upstream pod server, started through the real launcher<br/>crates/stratum-e2e/src/lib.rs:8"]
        CTL["stratumd serve with the pod flags<br/>crates/stratum-e2e/src/lib.rs:11"]
        GTE["stratum-gate<br/>crates/stratum-e2e/src/lib.rs:12"]
        CLI["stratum client for administrator and each tenant<br/>crates/stratum-e2e/src/lib.rs:13"]
        REC1["optional recording proxy between gate and pod server<br/>crates/stratum-e2e/tests/e2e/main.rs:8"]
        REC2["optional second proxy between controller and pod server<br/>crates/stratum-e2e/tests/e2e/main.rs:10"]
    end
    subgraph W["Work tests only"]
        FK["stratum-fake-docker as the tenant daemon<br/>crates/stratum-e2e/tests/e2e/support/binaries.rs:236"]
        RUN["real runner and pod proxy binaries<br/>crates/stratum-e2e/tests/e2e/support/binaries.rs:243"]
    end
    END["every child killed when the test ends<br/>crates/stratum-e2e/tests/e2e/main.rs:7"]
    CLI --> GTE --> REC1 --> POD
    CLI --> CTL --> REC2 --> POD
    CTL -.- RUN
    RUN --> FK
    T --> END
```

**What it shows.** Each test starts its own node: the real controller, gate and client, and the real pod server named by the environment. A scenario that must show what reached the pod puts a recording proxy in the path. Work scenarios add the real runner and pod proxy against the fake engine.

**Why it is this way.** Every child is killed when its test ends whatever the outcome, and ports and directories are per test, so tests do not share state (`crates/stratum-e2e/tests/e2e/main.rs:3-7`).

**Drift:** the test target's header says the suite covers Steps 2 and 3a (`crates/stratum-e2e/tests/e2e/main.rs:1`), while its module list holds the Step 3b scenarios (`crates/stratum-e2e/tests/e2e/main.rs:36-41`) and the crate's own header already names 3b-1 to 3b-3 (`crates/stratum-e2e/src/lib.rs:1`).

## ES-05.4 The fake engine against the real runner

```mermaid
sequenceDiagram
    autonumber
    participant RN as runner via bollard
    participant DS as dispatch<br/>crates/stratum-fake-docker/src/docker.rs:121
    participant EN as start<br/>crates/stratum-fake-docker/src/engine.rs:813
    participant CT as handle<br/>crates/stratum-fake-docker/src/control.rs:26
    participant TS as test
    RN->>DS: create container with mounts and limits
    DS->>DS: record the request, check the profile (docker.rs:423)
    DS-->>RN: 201 with an id
    RN->>DS: start container
    DS->>EN: run the job image binary as a host process (docker.rs:484)
    Note over EN: a gated job runs the engine's own binary<br/>in hold mode instead (engine.rs:400)
    EN-->>RN: 204, process in its own group (engine.rs:864)
    RN->>DS: a call outside the pinned subset
    DS-->>RN: 501 not implemented (docker.rs:199)
    TS->>CT: read the request record, set behaviour, hold, release
    CT-->>TS: what the runner sent
    TS->>CT: daemon restart
    CT-->>TS: every running container ended with 137
```

**What it shows.** The fake answers the subset of the Docker API the runner uses over a Unix socket, records every request, and runs a started container as a host process in its own process group so it outlives a killed runner. A control route under a reserved prefix lets a test read the record, set delays, hold requests at a point, restart the "daemon" and inject environment (`crates/stratum-fake-docker/src/lib.rs:99-106`). Any call outside the subset is a loud 501 (`crates/stratum-fake-docker/src/lib.rs:16-18`).

It also stands in for the runner's start gate (issue 129, off by default in the runner, `docs/expectations/step-3b.md:618`). A create whose `Entrypoint` is the single entry `/.stratum/gate` is a held job (`crates/stratum-fake-docker/src/engine.rs:424-428`). Its start spawns the fake's own binary with the hold flag, the bound release directory and the create's `Cmd` (`crates/stratum-fake-docker/src/engine.rs:400-420`), and `hold_entry` then runs the real `stratum_start_gate::run` on them (`crates/stratum-fake-docker/src/lib.rs:135-146`). The runner can therefore read the cgroup limit files, which the fake writes at spawn, while the payload has not run. The fake's crate now depends on `stratum-start-gate` (`crates/stratum-fake-docker/Cargo.toml:25`), and the end-to-end crate on `stratum-runner`, to ask the runner's own check which file it accepts as the shim (`crates/stratum-e2e/Cargo.toml:32`).

**Why it is this way.** It exists so the runner's request building, with bind `Mounts` and never `Binds`, no storage options, logging `none` and network `none`, is compared with the expected profile without a container daemon (`crates/stratum-fake-docker/src/lib.rs:6-11`). It is test support and never put in an image (`crates/stratum-fake-docker/src/lib.rs:3-4`).

**Debt:** the subset is kept in step with the runner's calls by a hand-copied list in the crate documentation (`crates/stratum-fake-docker/src/lib.rs:22-24`), so a new runner call surfaces as a 501 in a test and not as a compile error.

**Debt:** the doc comment `32 random bytes in hex: a container or daemon ID` now sits above `process_command` (`crates/stratum-fake-docker/src/engine.rs:394`) and `random_id` carries none (`crates/stratum-fake-docker/src/engine.rs:443`), because the gate change inserted the new functions between a comment and its item.

**Debt:** the fake cannot show the mount namespace a real daemon gives a job, since the process sees host paths and the harness passes the bind sources as flags (`crates/stratum-fake-docker/src/lib.rs:53-57`), so isolation by mount is proved only on a host run.

## ES-05.5 From expectation to test to evidence

```mermaid
stateDiagram-v2
    [*] --> Written
    Written --> Built: tests pass in CI
    Built --> Accepted: host run recorded
    Accepted --> Changed: later contract changes a rule
    Changed --> Built: tests moved
    note right of Written
        Contract under docs/expectations
        docs/expectations/step-3b.md:1
    end note
    note right of Built
        Scenario name starts with the ids it covers
        crates/stratum-e2e/src/lib.rs:20
    end note
    note right of Accepted
        Accepted only on the host run
        docs/design/ADR.md:75
    end note
    note right of Changed
        Step 4f changed four rules here
        docs/expectations/step-3b.md:9
    end note
```

**What it shows.** A decision starts as a written contract, is built when its tests pass, and is accepted only after a run on the host recorded as evidence. A later contract can change a rule, in which case the tests move and the contract says which. Scenario names carry the expectation ids they cover, such as `e3a_7_` (`crates/stratum-e2e/src/lib.rs:20-22`).

**Why it is this way.** D15 and D17 both use the wording "built ... accepted only on the host run" for their lifecycle (`docs/design/ADR.md:75`, `docs/design/ADR.md:119`).

**Debt:** the mapping from scenarios to expectations lives in evidence files named in the crate documentation, not in a machine-checked index (`crates/stratum-e2e/src/lib.rs:15-22`).

## ES-05.6 Host-only checks that CI cannot run

```mermaid
flowchart TB
    subgraph CI["What CI covers about the host"]
        C1["host script cases source the script and stub root, daemon, mounts<br/>deploy/host/tests/stratum-host-test.sh:5"]
        C2["every shell script found by its shebang, shellchecked<br/>.github/workflows/ci.yml:117"]
        C3["arm64 image builds for twelve targets<br/>.github/workflows/ci.yml:324"]
    end
    subgraph NOT["What CI states it does not prove"]
        N1["a node running on an arm64 host<br/>.github/workflows/ci.yml:227"]
        N2["the workspace and harness images on arm64<br/>.github/workflows/ci.yml:234"]
        N3["the fake engine cannot show a real mount namespace<br/>crates/stratum-fake-docker/src/lib.rs:53"]
    end
    ACC["accepted only on the host run, recorded as evidence<br/>docs/design/ADR.md:75"]
    GUARD["release file equals the workspace version, from a checkout<br/>deploy/host/tests/stratum-host-test.sh:936"]
    C1 --> ACC
    C3 --> N1
    N1 --> ACC
    N3 --> ACC
    C1 --> GUARD
```

**What it shows.** The host script's tests run with every host-touching function replaced, so everything except real root, a real daemon and real mounts is exercised for real on files under a temporary directory. CI says in terms what the arm64 job does not prove, and what it skips and why. Those gaps are closed by a host run that the records mark as the acceptance event.

**Why it is this way.** The host script hard-sets its `PATH`, so shims cannot reach it, and each case sources the script in a subshell and redefines the few functions that touch the host (`deploy/host/tests/stratum-host-test.sh:10-14`).

**Open:** which acceptance runs have been made on an arm64 host, since CI proves the images build and the tests pass there and the workflow states that a running node is not proved (`.github/workflows/ci.yml:225-228`).
