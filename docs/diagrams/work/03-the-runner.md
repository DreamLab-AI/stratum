---
id: WK-03
title: The runner
area: work
governing:
  - docs/crates/stratum-runner.md
  - docs/expectations/step-3b.md
  - deploy/README.md
  - docs/design/ADR.md
adrs: [D05, D06]
sources:
  - crates/stratum-runner/src/lib.rs
  - crates/stratum-runner/src/main.rs
  - crates/stratum-runner/src/cli.rs
  - crates/stratum-runner/src/server.rs
  - crates/stratum-runner/src/backend.rs
  - crates/stratum-runner/src/docker.rs
  - crates/stratum-runner/src/profile.rs
  - crates/stratum-runner/src/validate.rs
  - crates/stratum-runner/src/refusal.rs
  - crates/stratum-runner/src/cgroup.rs
  - crates/stratum-runner/src/service.rs
  - crates/stratum-runner/src/time.rs
  - crates/stratum-runner/src/start_gate.rs
  - crates/stratum-start-gate/src/lib.rs
  - crates/stratum-start-gate/src/main.rs
  - deploy/tenant-compose.gate.yml
  - docs/crates/stratum-runner.md
  - deploy/README.md
  - docs/design/ADR.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The runner is the one process that talks to the tenant container daemon (`crates/stratum-runner/src/lib.rs:1`). It serves `runner.sock` to the controller and acts on the daemon through its Docker API socket. A request never becomes a Docker call: the runner builds every job container itself from a profile fixed in its own code, so nothing in a create body can change how the container is confined (`crates/stratum-runner/src/profile.rs:80`). After a start it reads the container's own cgroup scope and kills the container if the kernel did not apply what was asked (`crates/stratum-runner/src/service.rs:963`).

This topic covers the process boundary, the create path, the fixed profile, the refusals, the limit check, and the start gate added for issue 129. The start gate holds a job's command back until the runner has verified the real cgroup and the controller releases the container. It is off unless two flags are given, and it has not been run against a real engine (`crates/stratum-runner/src/cli.rs:79`, `docs/crates/stratum-runner.md:19`).

Not covered here: workspace slots, the wipe walk and the workspace worker containers (WK-04), project mounts (WS-09), and the controller's side of the lease and the release call (WK-05). The runner's route table also serves those; they appear below only where they share the create path.

## For the business

A scheduled job runs in a sealed box with no network. The runner is the node's only hand on the machinery that makes those boxes. The controller says what is wanted, and the runner makes the box the same way every time: the job cannot name a bigger allowance, a different user or an extra door.

The runner also checks that the box really got the memory, processor and process allowance it was promised, and shuts it down at once if it did not. A very short job can finish before that check on some hosts, and the job is then counted as having failed to start and is tried again. A newer, optional mode holds the job at the door until the check has passed. That mode is switched off, and the project's own notes say it has not yet been tried on a real host, so that held mode is not yet something to rely on in production. The ordinary mode has had host runs, according to the project's notes.

## WK-03.1 Where the runner sits

```mermaid
flowchart TB
    CT["controller, over runner.sock<br/>crates/stratum-runner/src/server.rs:53"]
    RT["router, one route per call<br/>crates/stratum-runner/src/server.rs:376"]
    RN["Runner, per-owner lock<br/>crates/stratum-runner/src/service.rs:557"]
    BE["RuntimeBackend, the only way to a daemon<br/>crates/stratum-runner/src/backend.rs:306"]
    DK["DockerBackend, bollard over a Unix socket<br/>crates/stratum-runner/src/docker.rs:141"]
    TD["tenant daemon"]
    CG["cgroup slice mount, read only<br/>crates/stratum-runner/src/cgroup.rs:131"]
    GD["start gate: shim and release directories<br/>crates/stratum-runner/src/start_gate.rs:63"]
    CT --> RT --> RN
    RN --> BE --> DK --> TD
    RN -->|"reads limit files"| CG
    RN -->|"makes directory, writes marker"| GD
    TD -.->|"binds shim and directory into the job"| GD
```

**What it shows.** The controller reaches the runner only over its socket, whose mode is set to 0660 after `bind` (`crates/stratum-runner/src/server.rs:419`). Every call goes through `RuntimeBackend`, and `DockerBackend` is its one real implementation (`crates/stratum-runner/src/docker.rs:141`). The runner reads limits from a read-only mount of the tenant user's container slice, and it checks that the mount is a directory before it serves (`crates/stratum-runner/src/cli.rs:1062`). At start it also refuses a daemon with `live-restore` on, a cgroup version other than 2, a driver other than systemd, or no seccomp (`crates/stratum-runner/src/service.rs:125`, `crates/stratum-runner/src/service.rs:128`, `crates/stratum-runner/src/service.rs:131`, `crates/stratum-runner/src/service.rs:139`).

**Why it is this way.** The runner page states the intent: the runner is the only process that talks to the tenant daemon, and nothing in a request can change how a container is confined (`docs/crates/stratum-runner.md:11`). D05 starts with one Docker implementation against a dedicated rootless daemon (`docs/design/ADR.md:29`). Putting the trait between the service and bollard lets the fake engine and the in-process fake backend stand in for a daemon in tests. The start gate directories are drawn dotted because the runner writes them and the daemon only binds them, from the same host path (`deploy/tenant-compose.gate.yml:39`).

**Invariant:** the runner treats a container as its own only if its `org.stratum.node` label equals the runner's node DID (`crates/stratum-runner/src/service.rs:569`, `crates/stratum-runner/src/service.rs:574`).

## WK-03.2 Creating a job container

```mermaid
sequenceDiagram
    autonumber
    participant CT as controller
    participant SV as create<br/>crates/stratum-runner/src/server.rs:153
    participant RN as create<br/>crates/stratum-runner/src/service.rs:622
    participant PF as build_spec<br/>crates/stratum-runner/src/profile.rs:80
    participant DK as create<br/>crates/stratum-runner/src/docker.rs:462
    CT->>SV: POST create, one JSON body
    SV->>SV: read at most 64 KiB, parse strictly (:157)
    SV->>RN: parsed request
    RN->>RN: validate against ceilings (:623)
    RN->>RN: register the lease as pending, take the owner's turn (:624, :625)
    RN->>RN: refuse if not_after has passed (:627)
    RN->>PF: build the fixed spec (:650)
    PF-->>RN: spec with labels and mounts
    RN->>DK: inspect by name (:684)
    DK-->>RN: absent
    RN->>DK: image facts, refuse an absent image or a volume (:706)
    RN->>DK: create (:738)
    RN->>DK: start (:746)
    RN->>RN: read cgroup limits, kill on a mismatch (:757)
    RN-->>SV: name, id, state, limits_verified
    SV-->>CT: 200 with the answer
```

**What it shows.** The request is bounded and parsed before any state is touched (`crates/stratum-runner/src/server.rs:157`, `crates/stratum-runner/src/validate.rs:85`). The create then waits for its owner's turn, and only once that turn is held does it test `not_after` against the monotonic clock (`crates/stratum-runner/src/service.rs:625`, `crates/stratum-runner/src/service.rs:627`). The work after that runs in its own task, so a caller that disconnects cannot leave a container half made (`crates/stratum-runner/src/service.rs:635`). If the name already exists with the same labels and profile the create resumes it, and if either differs it is `container_identity_conflict` (`crates/stratum-runner/src/service.rs:689`, `crates/stratum-runner/src/service.rs:698`, `crates/stratum-runner/src/service.rs:703`). A failed create or start discards what the daemon made (`crates/stratum-runner/src/service.rs:742`, `crates/stratum-runner/src/service.rs:748`).

**Why it is this way.** Calls for one owner run in arrival order so that a wipe or a stop never overtakes a create in flight, and a create is registered as pending before it waits so that a list cannot miss it (`crates/stratum-runner/src/service.rs:624`). The expiry test runs after the wait because a create that queued past its window must not start (`crates/stratum-runner/src/service.rs:627`). A create for a lease whose container already exists with the same identity resumes it, so the controller can send a create again by its lease ID, which is the runner's half of D06's reconcile by stable operation ID (`crates/stratum-runner/src/service.rs:703`, `docs/design/ADR.md:30`).

**Invariant:** a create whose `not_after` has passed when its turn begins is refused with `create_expired` and nothing is created (`crates/stratum-runner/src/service.rs:627`).

**Debt:** the ungated path starts the container at `crates/stratum-runner/src/service.rs:746` and reads its limits only afterwards at `crates/stratum-runner/src/service.rs:757`; the runner's own page calls the interval between the two the unverified interval the contract accepts (`docs/crates/stratum-runner.md:148`).

## WK-03.3 The fixed job profile

```mermaid
flowchart TB
    RQ["create request: lease, owner, image id, limits, environment"]
    BS["build_spec<br/>crates/stratum-runner/src/profile.rs:80"]
    subgraph FIXED["fixed in code, never from the request"]
        direction TB
        F1["user 65532:65532<br/>crates/stratum-runner/src/profile.rs:102"]
        F2["read-only root, cap_drop ALL, no-new-privileges<br/>crates/stratum-runner/src/profile.rs:103"]
        F3["network none, private IPC and cgroup namespace<br/>crates/stratum-runner/src/profile.rs:106"]
        F4["logging none, restart policy no<br/>crates/stratum-runner/src/profile.rs:121"]
    end
    subgraph SIZED["sized from validated limits"]
        direction TB
        S1["memory, and swap equal to memory<br/>crates/stratum-runner/src/profile.rs:118"]
        S2["NanoCpus and pids limit<br/>crates/stratum-runner/src/profile.rs:119"]
        S3["tmpfs at /tmp, noexec nosuid nodev<br/>crates/stratum-runner/src/profile.rs:694"]
    end
    subgraph MOUNTS["mounts"]
        direction TB
        M1["lease directory, read-only, at /run/stratum<br/>crates/stratum-runner/src/profile.rs:111"]
        M2["egress directory, label job/2<br/>crates/stratum-runner/src/profile.rs:136"]
        M3["gate shim and release directory, label job/3 or job/4<br/>crates/stratum-runner/src/profile.rs:156"]
    end
    RQ --> BS --> FIXED --> SIZED --> MOUNTS
```

**What it shows.** `build_spec` sets the user, the read-only root, every capability dropped, `no-new-privileges`, network `none`, private IPC and cgroup namespaces, no logging and no restart (`crates/stratum-runner/src/profile.rs:102`, `crates/stratum-runner/src/profile.rs:103`, `crates/stratum-runner/src/profile.rs:104`, `crates/stratum-runner/src/profile.rs:105`, `crates/stratum-runner/src/profile.rs:106`, `crates/stratum-runner/src/profile.rs:107`, `crates/stratum-runner/src/profile.rs:109`, `crates/stratum-runner/src/profile.rs:121`, `crates/stratum-runner/src/profile.rs:122`). Swap equals memory, so a job has none (`crates/stratum-runner/src/profile.rs:118`). The `/tmp` tmpfs carries `noexec,nosuid,nodev` and the size from the request (`crates/stratum-runner/src/profile.rs:694`). The one bind mount `build_spec` makes is the lease's own directory (`crates/stratum-runner/src/profile.rs:111`). Egress, a workspace slot and the start gate each add mounts afterwards, and the egress and gate additions move the profile label (`crates/stratum-runner/src/profile.rs:136`, `crates/stratum-runner/src/profile.rs:156`).

**Why it is this way.** The controller supplies facts and the runner supplies confinement, so nothing in a request can change how a container is confined (`docs/crates/stratum-runner.md:11`). The label is part of the identity a resumed container must match, which is why the gate's `job/3` makes a container that an older runner left in `Created` fail the identity check instead of being started ungated (`crates/stratum-runner/src/service.rs:689`).

**Drift (runner page invariants vs code):** the runner's own page lists one read-only bind in its invariant on the profile (`docs/crates/stratum-runner.md:129`), while the create path adds an egress mount, a workspace mount and the two gate mounts to the spec (`crates/stratum-runner/src/service.rs:664`, `crates/stratum-runner/src/service.rs:672`, `crates/stratum-runner/src/service.rs:681`).

## WK-03.4 What the runner refuses

```mermaid
flowchart TB
    IN["a call on runner.sock"]
    IN --> RT{"known route and method?"}
    RT -->|"no route"| R404["404 not_found<br/>crates/stratum-runner/src/server.rs:253"]
    RT -->|"wrong method"| R405["405 bad_request<br/>crates/stratum-runner/src/server.rs:257"]
    RT -->|yes| BODY{"body within 64 KiB and strict JSON?"}
    BODY -->|no| R400A["400 bad_request, field body<br/>crates/stratum-runner/src/server.rs:158"]
    BODY -->|yes| LIM{"limits non-zero, within ceilings, tmp below memory?"}
    LIM -->|no| R400B["400 bad_request, field names the limit<br/>crates/stratum-runner/src/validate.rs:299"]
    LIM -->|yes| ENV{"environment names this installation and pod?"}
    ENV -->|no| R400C["400 bad_request, env field<br/>crates/stratum-runner/src/validate.rs:331"]
    ENV -->|yes| EXP{"not_after not passed?"}
    EXP -->|no| R409A["409 create_expired<br/>crates/stratum-runner/src/service.rs:629"]
    EXP -->|yes| DIR{"egress bridge, egress directory, slot and gate directory acceptable?"}
    DIR -->|no| R409D["409 conflict or workspace_mismatch<br/>crates/stratum-runner/src/service.rs:653"]
    DIR -->|yes| ID{"name free or same identity?"}
    ID -->|no| R409B["409 container_identity_conflict<br/>crates/stratum-runner/src/service.rs:698"]
    ID -->|yes| IMG{"image present, no volume, a command if gated?"}
    IMG -->|no| R409C["409 image_absent, image_has_volumes, image_has_no_command<br/>crates/stratum-runner/src/service.rs:709"]
    IMG -->|yes| MK{"gated, and a release marker already there?"}
    MK -->|yes| R409E["409 conflict<br/>crates/stratum-runner/src/service.rs:731"]
    MK -->|no| DM{"daemon answers?"}
    DM -->|"unreachable"| R503["503 daemon_unavailable, outcome unknown<br/>crates/stratum-runner/src/refusal.rs:87"]
    DM -->|"refused or unreadable"| R502["502 daemon_error<br/>crates/stratum-runner/src/refusal.rs:95"]
    DM -->|yes| OK["created and started"]
```

**What it shows.** Refusals are built as `Refusal` values with a status, a code, a fixed message and an optional field name (`crates/stratum-runner/src/refusal.rs:12`). Validation names the member that failed, such as `limits.pids` or `env.STRATUM_POD` (`crates/stratum-runner/src/validate.rs:299`, `crates/stratum-runner/src/validate.rs:337`). Image refusals sit after the identity check (`crates/stratum-runner/src/service.rs:709`, `crates/stratum-runner/src/service.rs:715`, `crates/stratum-runner/src/service.rs:723`). A gate fault becomes a 409 `conflict` (`crates/stratum-runner/src/start_gate.rs:127`).

**Why it is this way.** The messages are static strings, so a refusal has no room for the lease secret the request body held (`crates/stratum-runner/src/refusal.rs:12`). The parser overwrites the body's strings after a failed parse (`crates/stratum-runner/src/validate.rs:102`, `crates/stratum-runner/src/validate.rs:96`). A daemon that cannot be reached is an unknown outcome and not a refusal that something is stopped: the runner page says the controller never takes either as evidence that a container is stopped (`docs/crates/stratum-runner.md:134`).

**Invariant:** a create body over 64 KiB is refused while being read, before any parse (`crates/stratum-runner/src/server.rs:157`, `crates/stratum-runner/src/validate.rs:25`).

## WK-03.5 Verifying limits, ungated and held

```mermaid
flowchart TB
    ST["container started"]
    ST --> GATED{"start gate on?"}
    GATED -->|no| ONE["verify_limits: read the four files once<br/>crates/stratum-runner/src/service.rs:963"]
    ONE --> M1{"all four match?"}
    M1 -->|yes| V1["limits_verified true, held false<br/>crates/stratum-runner/src/service.rs:992"]
    M1 -->|"no, or a file missing"| K1["kill, limits_verified false<br/>crates/stratum-runner/src/service.rs:986"]
    GATED -->|yes| POLL["verify_held: poll every 20 ms for up to 2 s<br/>crates/stratum-runner/src/service.rs:850"]
    POLL --> M2{"all four match?"}
    M2 -->|yes| V2["held true when the state is Running<br/>crates/stratum-runner/src/service.rs:887"]
    M2 -->|"window ends"| K2["kill, limits_verified false<br/>crates/stratum-runner/src/service.rs:876"]
    V2 --> REL["release reads again against the container's own profile<br/>crates/stratum-runner/src/start_gate.rs:513"]
    REL --> M3{"all four match?"}
    M3 -->|yes| MK["write marker<br/>crates/stratum-runner/src/service.rs:953"]
    M3 -->|no| K3["kill, 409 conflict, no marker<br/>crates/stratum-runner/src/service.rs:948"]
```

**What it shows.** The four files are `cpu.max`, `memory.max`, `memory.swap.max` and `pids.max`, read from `docker-<full id>.scope` under the slice mount; swap is expected to read `0` (`crates/stratum-runner/src/cgroup.rs:131`, `crates/stratum-runner/src/cgroup.rs:134`, `crates/stratum-runner/src/cgroup.rs:54`). `mismatches` names each file that differs (`crates/stratum-runner/src/cgroup.rs:60`). The ungated check reads once, and a missing file is a failure (`crates/stratum-runner/src/service.rs:970`). The held check polls, because early reads can show unlimited values while the job is held and the payload has not started (`crates/stratum-runner/src/service.rs:858`, `crates/stratum-runner/src/service.rs:860`, `crates/stratum-runner/src/service.rs:873`). The window is 2 seconds and the interval 20 ms (`crates/stratum-runner/src/start_gate.rs:56`, `crates/stratum-runner/src/start_gate.rs:59`). A release has no create request to take limits from, so it recomputes them from the profile of the container the runner made (`crates/stratum-runner/src/start_gate.rs:513`, `crates/stratum-runner/src/service.rs:938`).

**Why it is this way.** The scope name is built from the full container ID, which is 64 lower-case hex digits, so the path cannot leave the slice (`crates/stratum-runner/src/cgroup.rs:134`). The issue 129 record is that on a rootless daemon with the systemd driver a fast job's scope can be gone before one read, which counted as `limits_not_applied`; holding the command removes that race, on paper (`docs/crates/stratum-runner.md:21`).

**Invariant:** `held: true` is answered only when the limits matched and the container is `Running` (`crates/stratum-runner/src/service.rs:887`).

**Invariant:** a failed kill is returned as an error and never as a stopped container, so on the two verify paths `limits_verified: false` means the container is already stopped (`crates/stratum-runner/src/service.rs:876`, `crates/stratum-runner/src/service.rs:986`).

**Open:** is 2 seconds long enough on a real rootless engine? The constant is `crates/stratum-runner/src/start_gate.rs:56` and the runner's page lists the poll window among the checks not run on a host (`docs/crates/stratum-runner.md:39`).

## WK-03.6 The start gate

```mermaid
sequenceDiagram
    autonumber
    participant CT as controller
    participant CL as start_gate_of<br/>crates/stratum-runner/src/cli.rs:1023
    participant GT as check<br/>crates/stratum-runner/src/start_gate.rs:367
    participant RN as release<br/>crates/stratum-runner/src/service.rs:906
    participant CG as read<br/>crates/stratum-runner/src/cgroup.rs:131
    participant SH as run<br/>crates/stratum-start-gate/src/lib.rs:87
    Note over CL,GT: at start, flags given together or not at all, otherwise off
    CL->>GT: check shim and directory (:1029)
    Note over GT: regular file, owner uid 0 as the runner sees it<br/>crates/stratum-runner/src/start_gate.rs:140<br/>mode 0755 or 0555, no setuid setgid sticky bit<br/>crates/stratum-runner/src/start_gate.rs:142<br/>static ELF, native machine, no PT_INTERP<br/>crates/stratum-runner/src/start_gate.rs:385
    GT-->>CL: ok, or the runner refuses to start
    CT->>RN: create, held (create path, see WK-03.2)
    RN->>GT: prepare the lease's release directory
    RN->>CG: poll the four limit files
    CG-->>RN: matched
    RN-->>CT: held true, nothing of the job has run
    CT->>RN: POST release, after opening the signing window
    RN->>CG: read again, compare with the container's profile
    CG-->>RN: matched
    RN->>GT: write marker go through a temporary file and a rename
    GT-->>RN: written, or already there
    SH->>SH: sees the marker within 20 ms, then exec the image command (:75, :92)
    Note over RN,SH: kill of a held container, no marker<br/>crates/stratum-runner/src/service.rs:1047
```

**What it shows.** The gate is off by default: both flags default to empty, and it has not been run against a real engine, as the runner page and the deploy guide both say; the shim as PID 1, bind targets through an image's own `/.stratum`, and the rootless daemon binding both paths are each listed there as unrun (`crates/stratum-runner/src/cli.rs:79`, `docs/crates/stratum-runner.md:19`, `deploy/README.md:282`). With neither flag every create is the ungated one; with one flag alone or a relative path the runner refuses to start (`crates/stratum-runner/src/cli.rs:1008`, `crates/stratum-runner/src/cli.rs:1017`). The shim is opened without following links, and its mode, owner and type are judged from the descriptor (`crates/stratum-runner/src/start_gate.rs:367`, `crates/stratum-runner/src/start_gate.rs:137`). The static check reads the ELF header, accepts `ET_EXEC` or `ET_DYN`, requires the machine to match the runner's own, and refuses any program header of type `PT_INTERP` (`crates/stratum-runner/src/start_gate.rs:236`, `crates/stratum-runner/src/start_gate.rs:239`, `crates/stratum-runner/src/start_gate.rs:260`). For a create, `prepare` makes `<dir>/<lease>/` with mode 0755 and checks it through a descriptor, `mount_gate` makes the shim the entrypoint, and `hold_command` carries the image's entrypoint and command, or the create is `image_has_no_command` (`crates/stratum-runner/src/start_gate.rs:433`, `crates/stratum-runner/src/profile.rs:158`, `crates/stratum-runner/src/profile.rs:172`, `crates/stratum-runner/src/service.rs:721`). A marker already present with no container is a 409 (`crates/stratum-runner/src/service.rs:731`).

Release works under the owner's turn, accepts only a gated profile version, and a running container or one whose marker is already there, reads the limits again, and only then writes the marker: a temporary file, `fsync`, then `renameat` to `go` (`crates/stratum-runner/src/service.rs:913`, `crates/stratum-runner/src/service.rs:917`, `crates/stratum-runner/src/service.rs:921`, `crates/stratum-runner/src/start_gate.rs:479`, `crates/stratum-runner/src/start_gate.rs:485`, `crates/stratum-runner/src/start_gate.rs:486`). The runner answers `conflict` for four causes: a container that has not been started, one that is not running and was never released, limits that no longer match (the runner kills the container first, and writes no marker) and a marker that could not be written (`crates/stratum-runner/src/service.rs:923`, `crates/stratum-runner/src/service.rs:930`, `crates/stratum-runner/src/service.rs:949`, `crates/stratum-runner/src/service.rs:953`). A second release finds the marker and writes nothing (`crates/stratum-runner/src/start_gate.rs:475`). The shim is a std-only binary whose release directory is a constant, it polls every 20 ms, never gives up, and replaces itself with the command by `exec`; with no command it exits 127 (`crates/stratum-start-gate/src/lib.rs:42`, `crates/stratum-start-gate/src/lib.rs:48`, `crates/stratum-start-gate/src/lib.rs:75`, `crates/stratum-start-gate/src/lib.rs:90`, `crates/stratum-start-gate/src/lib.rs:92`, `crates/stratum-start-gate/src/main.rs:11`). A held container, running with no marker, is killed and not stopped, because the shim as PID 1 has no SIGTERM handler and a stop would wait out the grace period for nothing (`crates/stratum-runner/src/service.rs:1047`, `crates/stratum-runner/src/service.rs:1057`). A gate directory that cannot be read counts as not held, so a released payload keeps its grace period (`crates/stratum-runner/src/service.rs:1071`).

**Why it is this way.** The repository owner decided on 17 December 2026 to hold the original command in a trusted launcher until the runner has verified the real cgroup, and to stay fail-closed until a real-engine test passes (`docs/crates/stratum-runner.md:23`). The shim must be static because it runs inside the job's own root: a dynamic one would be loaded by the image's loader and libc, so code the image chooses would run before verification (`crates/stratum-runner/src/start_gate.rs:382`). The release directory is a constant because the job controls its environment and the image controls its command line (`crates/stratum-start-gate/src/main.rs:1`). The release is a separate call that follows the opening of the signing window, and is not part of the create (`docs/crates/stratum-runner.md:33`). The compose overlay mounts both paths into the runner at the host path, with the shim read-only and the release directory read-write (`deploy/tenant-compose.gate.yml:36`, `deploy/tenant-compose.gate.yml:39`).

**Invariant:** the marker is written only after a read of the container's own scope that matched, and only under the owner's turn (`crates/stratum-runner/src/service.rs:913`, `crates/stratum-runner/src/service.rs:939`, `crates/stratum-runner/src/service.rs:953`).

**Invariant:** the runner refuses to start with the gate on unless the shim passes the static ELF check (`crates/stratum-runner/src/start_gate.rs:385`, `crates/stratum-runner/src/cli.rs:1029`).

**Invariant:** a job cannot release itself: the lease's release directory is bound into the container read-only and the shim's release directory is a compiled-in constant (`crates/stratum-runner/src/start_gate.rs:354`, `crates/stratum-runner/src/start_gate.rs:356`, `crates/stratum-start-gate/src/lib.rs:42`).


## WK-03.7 A held container across a resume

```mermaid
stateDiagram-v2
    [*] --> Created: create, shim as entrypoint
    Created --> RunningHeld: start then verify, held true
    RunningHeld --> RunningReleased: release writes go
    RunningHeld --> Killed: limits never matched in the window, mismatch at release, or stop
    RunningReleased --> Killed: mismatch on resume
    RunningReleased --> Exited: payload ends
    RunningHeld --> ExitedHeld: exits with no marker
    Exited --> [*]: reported released
    ExitedHeld --> [*]: payload never ran
    Killed --> [*]: limits_verified false
```

**What it shows.** A create for a name that already exists, with the same gated profile, goes to `resume_held` (`crates/stratum-runner/src/service.rs:703`, `crates/stratum-runner/src/service.rs:797`). `Created` is started and verified as held. `Running` with the marker is verified once and not reported held, and `Running` without it is verified as held again (`crates/stratum-runner/src/service.rs:805`, `crates/stratum-runner/src/service.rs:810`, `crates/stratum-runner/src/service.rs:816`). `Exited` with the marker is answered as verified and released, and `Exited` without it is answered unverified, which the controller counts as an attempt (`crates/stratum-runner/src/service.rs:825`, `crates/stratum-runner/src/service.rs:835`). The `Killed` state on a failed release is reached through `crates/stratum-runner/src/service.rs:948`.

**Why it is this way.** The restart policy is `no` and only a container in `Created` is started on a resume (`crates/stratum-runner/src/service.rs:805`), so the payload cannot run twice, and the marker records on disk across a runner restart whether the payload was released (`crates/stratum-runner/src/service.rs:797`, `crates/stratum-runner/src/start_gate.rs:459`).

**Invariant:** a fresh create is refused when a release marker for the lease already exists, because a container made behind it would run its payload at once with no limits verified (`crates/stratum-runner/src/service.rs:731`).
