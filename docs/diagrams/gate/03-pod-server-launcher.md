---
id: GT-03
title: The pod server and its launcher
area: gate
governing: [docs/design/ADR.md, docs/guides/pod-applications.md]
adrs: [D04]
sources:
  - crates/stratum-pod-launch/src/lib.rs
  - crates/stratum-pod-launch/src/main.rs
  - crates/stratum-pod-launch/src/admin_key.rs
  - crates/stratum-pod-launch/src/control.rs
  - crates/stratum-pod-launch/src/origin.rs
  - crates/stratum-pod-launch/src/server_env.rs
  - crates/stratum-pod-launch/src/error.rs
  - crates/stratum-controller/src/control.rs
  - crates/stratum-controller/src/api/public.rs
  - docs/design/ADR.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

The pod server (`solid-pod-rs-server`) is a third-party binary configured only by environment variables. `stratum-pod-launch` is the small wrapper that waits for two files the controller writes, validates them, builds the whole environment from nothing and replaces itself with the pod server (`crates/stratum-pod-launch/src/lib.rs:194`). D04 fixes the intent: the pod server is bound to the internal network, its registration-opening settings are never set, and the gate sits in front of it (`docs/design/ADR.md:24`).

Two things in this topic differ from the plan. The plan listed a "pod path layout and WAC" diagram. The launcher carries no path layout: it sets only the storage root (`crates/stratum-pod-launch/src/server_env.rs:17`), and the per-member `/pods/<64-hex>/` layout is enforced by the gate (GT-01.3) and by the pod server. That diagram is replaced by one on how the launcher reads the control files. The plan also named the controller's `control.rs`; it is cited here only for the writer side of the control directory contract.

## For the business

Before a node's storage server starts, it needs two facts that only the node's controller knows: the node's public address and a secret that lets the controller manage storage. A small starter program waits for both, checks them carefully, hands them to the storage server and then gets out of the way. It does not store them.

The starter also decides what the storage server is not told. Because every setting is chosen explicitly, the options that would let a stranger create an account on the storage server are never switched on. Admission stays with the node's own invitation process.

## GT-03.1 Launch wait and exec

```mermaid
sequenceDiagram
    autonumber
    participant AR as Args.validate<br/>crates/stratum-pod-launch/src/lib.rs:143
    participant RN as run<br/>crates/stratum-pod-launch/src/lib.rs:209
    participant WT as wait_for_control_files<br/>crates/stratum-pod-launch/src/control.rs:185
    participant EV as ServerEnv<br/>crates/stratum-pod-launch/src/server_env.rs:151
    participant SV as pod server process
    RN->>AR: validate server path, port, pod root (lib.rs:144)
    AR-->>RN: Launch or LaunchError.Setting, exit 2 (error.rs:71)
    RN->>WT: poll the control directory (lib.rs:211)
    loop every 1 s until both files are ready
        WT->>WT: ControlWatcher.poll reads both files (crates/stratum-pod-launch/src/control.rs:117)
        WT-->>RN: announce missing names once (crates/stratum-pod-launch/src/control.rs:185)
    end
    WT-->>RN: timed out after the limit, exit 3 (crates/stratum-pod-launch/src/control.rs:208)
    WT-->>RN: ControlFiles when both parse
    RN->>EV: from_control_files builds eight variables (lib.rs:224)
    RN->>RN: drop files, key zeroised (lib.rs:233)
    RN->>SV: exec with env_clear and only those variables (lib.rs:195)
    Note over SV: exec failure is exit 126 (error.rs:17)
```

**What it shows.** The launcher validates its own flags, polls the control directory once a second (`crates/stratum-pod-launch/src/control.rs:23`), builds the environment from the two parsed files, drops them and calls `exec`. With a wait limit of zero it waits for ever. Every failure maps to one of four exit codes: refused files 1, usage 2, timeout 3, exec failure 126 (`crates/stratum-pod-launch/src/error.rs:10`).

**Why it is this way.** The controller and the pod server start in separate containers with no ordering, so the launcher tolerates files that do not exist yet or are empty for up to five seconds (`crates/stratum-pod-launch/src/control.rs:26`) and refuses them after that.

**Invariant:** the pod server starts with `env_clear` plus the eight named variables and nothing inherited from the launcher's environment (`crates/stratum-pod-launch/src/lib.rs:195`).

## GT-03.2 Environment built from nothing

```mermaid
flowchart TB
    S["ServerSettings<br/>host, port, pod root, log level<br/>crates/stratum-pod-launch/src/server_env.rs:81"]
    O["CanonicalOrigin<br/>crates/stratum-pod-launch/src/origin.rs:110"]
    K["AdminKey<br/>crates/stratum-pod-launch/src/admin_key.rs:56"]
    N["SERVER_ENV_NAMES, eight names<br/>crates/stratum-pod-launch/src/server_env.rs:14"]
    V["JSS_HOST, JSS_PORT, JSS_ROOT"]
    B["JSS_BASE_URL, JSS_PUBLIC_BASE_URL, SOLID_ALLOWED_ORIGINS<br/>all three the canonical origin"]
    A["SOLID_ADMIN_KEY"]
    L["RUST_LOG"]
    Z["each value wrapped in Zeroizing<br/>crates/stratum-pod-launch/src/server_env.rs:169"]
    X["exec_server<br/>crates/stratum-pod-launch/src/lib.rs:194"]
    S --> V
    O --> B
    K --> A
    S --> L
    V --> N
    B --> N
    A --> N
    L --> N
    N --> Z --> X
```

**What it shows.** Eight values are zipped against eight fixed names, three of which carry the same canonical origin. The key is the only secret. Its `Debug` output is redacted, both on the key type (`crates/stratum-pod-launch/src/admin_key.rs`) and in the environment's `Debug` (`crates/stratum-pod-launch/src/server_env.rs:192`).

**Why it is this way.** The values are zipped positionally against the name list, so adding a ninth variable means changing the list and the array together. Settings reject a zero port and a relative pod root (`crates/stratum-pod-launch/src/server_env.rs:88`).

**Debt:** the name list and the value array in `ServerEnv::new` are two parallel structures tied only by position and length (`crates/stratum-pod-launch/src/server_env.rs:14`, `crates/stratum-pod-launch/src/server_env.rs:151`).

## GT-03.3 Closed registration

```mermaid
flowchart TB
    D["D04: start solid-pod-rs with neither registration-opening setting<br/>docs/design/ADR.md:24"]
    E["launcher passes eight variables only<br/>crates/stratum-pod-launch/src/server_env.rs:14"]
    C["environment cleared first<br/>crates/stratum-pod-launch/src/lib.rs:195"]
    R["no registration variable in the list"]
    G["pod server answers 403 for account creation<br/>per D04, not checked in this crate"]
    Q["confirmation from the server's NodeInfo<br/>per D04, no code here"]
    D --> E --> R
    D --> C --> R
    R --> G
    G --> Q
```

**What it shows.** Registration is closed by omission: the launcher never sets a registration-opening variable, and `env_clear` stops one being inherited from the container. The 403 on `/.pods` and `/api/accounts/new` and the NodeInfo confirmation are what D04 requires of the running server, and this crate does not test them.

**Why it is this way.** D03 and D04 make admission the node's own invitation flow, with membership and pod provisioning done by the controller (`docs/design/ADR.md:24`).

**Invariant:** the controller reads the pod server's NodeInfo on each readiness answer and reports the node degraded if it says registration is open (`crates/stratum-controller/src/api/public.rs:53`); the launcher itself queries nothing (`crates/stratum-pod-launch/src/lib.rs:209`).

## GT-03.4 How the control files are read

```mermaid
flowchart TB
    A["open with NOFOLLOW, NONBLOCK, CLOEXEC<br/>crates/stratum-pod-launch/src/control.rs:247"]
    A -->|"not found"| ABS["Absent, keep waiting"]
    A -->|"symlink"| R1["Refused Symlink"]
    A --> T{"regular file?<br/>crates/stratum-pod-launch/src/control.rs:266"}
    T -->|"fifo, socket, other"| R2["Refused NotRegularFile"]
    T --> M{"admin key mode has group or other bits?<br/>crates/stratum-pod-launch/src/control.rs:270"}
    M -->|yes| R3["Refused GroupOrOtherAccess"]
    M --> SZ{"over 4096 bytes?<br/>crates/stratum-pod-launch/src/control.rs:273"}
    SZ -->|yes| R4["Refused TooLarge"]
    SZ --> EM{"zero bytes?<br/>crates/stratum-pod-launch/src/control.rs:293"}
    EM -->|"empty up to 5 s"| ABS
    EM -->|"empty for 5 s"| R5["Refused StayedEmpty<br/>crates/stratum-pod-launch/src/control.rs:226"]
    EM -->|"bytes"| P["parse origin or admin key"]
    P -->|"fails"| R6["Refused Origin or AdminKey"]
    P -->|ok| OK["Ready"]
```

**What it shows.** Each file is opened without following links, checked for type, mode and size, then parsed. Only the admin key is checked for owner-only mode, because the origin is not secret (`crates/stratum-pod-launch/src/control.rs:118`). A file that stays empty is refused rather than waited on for ever.

**Why it is this way.** A control directory shared between containers is a path an attacker with write access to the volume could abuse, so the launcher refuses symlinks and special files and reads at most 4097 bytes (`crates/stratum-pod-launch/src/control.rs:28`).

**Invariant:** the canonical origin must be one ASCII line ending in a newline, with `http` or `https`, a lower-case DNS or canonical IPv4 host, no user information and a port that is not the scheme's default (`crates/stratum-pod-launch/src/origin.rs:96`, `crates/stratum-pod-launch/src/origin.rs:125`, `crates/stratum-pod-launch/src/origin.rs:192`).

## GT-03.5 Control directory contract

```mermaid
flowchart TB
    subgraph W["written by the controller"]
        C1["prepare_admin_key: 32 random bytes as 64 hex<br/>crates/stratum-controller/src/control.rs:69"]
        C2["create_exclusive, never rewritten<br/>crates/stratum-controller/src/control.rs:80"]
        C3["write_canonical_origin, atomic, skipped if empty or unchanged<br/>crates/stratum-controller/src/control.rs:119"]
    end
    subgraph R["read by the launcher"]
        L1["admin-key: 64 lower-case hex, optional trailing newline, owner-only<br/>crates/stratum-pod-launch/src/admin_key.rs:56"]
        L2["canonical-origin: one line, newline required<br/>crates/stratum-pod-launch/src/origin.rs:87"]
    end
    C1 --> C2 --> L1
    C3 --> L2
```

**What it shows.** The controller creates the admin key once with an exclusive create and refuses to replace a malformed one (`crates/stratum-controller/src/control.rs:96`). It writes the origin atomically with a newline. The launcher parses the same two files with its own rules.

**Why it is this way.** The two programs share no code, so the contract is the table at the head of the controller's `control.rs` plus two independent parsers.

**Debt:** the two control files differ on the trailing newline: the admin key is written without one and both readers tolerate one (`crates/stratum-controller/src/control.rs:95`, `crates/stratum-pod-launch/src/admin_key.rs:56`), while the canonical origin is written with one and the launcher requires it (`crates/stratum-controller/src/control.rs:117`, `crates/stratum-pod-launch/src/origin.rs:96`).

**Debt:** the 64-hex length is written as two constants, `ADMIN_KEY_BYTES` times two in the controller and `ADMIN_KEY_HEX_LEN` in the launcher (`crates/stratum-controller/src/control.rs:24`, `crates/stratum-pod-launch/src/admin_key.rs:8`).
