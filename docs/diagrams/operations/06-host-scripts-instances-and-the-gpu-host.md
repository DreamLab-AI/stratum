---
id: OP-06
title: Host scripts, instances and the GPU host
area: operations
governing: [deploy/host/README.md, deploy/gcpu/README.md, docs/design/ADR.md]
adrs: [D01, D08, D09]
sources:
  - deploy/host/stratum-host.sh
  - deploy/host/stratum-instance
  - deploy/host/stratum-gateway.service
  - deploy/host/stratum-hub.service
  - deploy/host/stratum-relay.service
  - deploy/host/stratum-sidecar-relay.service
  - deploy/host/stratum-egress-proxy@.service
  - deploy/stratum-memory-provision.sh
  - deploy/stratum-memory-backup.sh
  - deploy/gcpu/stratum-gcpu.service
  - deploy/gcpu/probe.sh
  - deploy/gcpu/gcpu.toml
  - deploy/gcpu/loom-routes.toml
  - deploy/examples/instance.env.example
  - deploy/examples/host.env.example
  - deploy/examples/node.env.example
  - deploy/examples/tenant.env.example
  - crates/stratum-instance-lock/src/lib.rs
  - deploy/host/README.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

Two root-run bash scripts prepare a host and run its nodes. `stratum-host.sh` prepares the host in numbered items (cgroups, the tenant daemon user, subordinate ID ranges, lingering, the tenant's rootless daemon, the bridge directories, workspace slots, and others) and has a read-only `check` that reports one PASS or FAIL line per item. `stratum-instance` runs one node's two Compose projects and its host preparation from one instance file, and refuses any combination of instance files in which two nodes would share a port, a project name, a directory or a user (`deploy/host/stratum-instance:528`). The guided flow (OP-04) drives both scripts and reimplements neither.

Alongside them are systemd units for the host daemons (the model gateway, the MCP hub, the federation relay, the sidecar relay and the per-instance egress proxy), two scripts for the members' memory databases, a small private GPU host with its own hub configuration, and a crate, `stratum-instance-lock`, that gives a service that binds Unix sockets one advisory lock before it touches any socket path. Images and the Compose projects are OP-05; the sockets those daemons serve are used by the workspace topics.

## For the business

A host that runs a Stratum node has to be prepared once, as the machine's administrator, and the preparation is a list of items, each of which can be checked without changing anything. A single instance file per node names its ports, accounts and folders, and a wrapper refuses to start two nodes whose files would collide. The wrapper also refuses to start anything that would listen beyond the machine's own address, whatever an override file says.

Each member who uses shared memory gets their own database and their own database login, and the memory dumps are encrypted before they are written. A separate private GPU machine can serve a single trusted operator through a locked-down service with no network, one connection at a time.

## OP-06.1 Units and what each runs

```mermaid
flowchart TB
    subgraph HOSTD["Host daemons: systemd units"]
        GW["stratum-gateway: checks its config, then serves<br/>stratum-gateway.service:31"]
        HUB["stratum-hub: MCP servers for workspaces<br/>stratum-hub.service:42"]
        REL["stratum-relay: federation relay, own user<br/>stratum-relay.service:35"]
        SRL["stratum-sidecar-relay: relay sockets for workspaces<br/>stratum-sidecar-relay.service:24"]
        EGP["stratum-egress-proxy at instance:<br/>one per instance, own user<br/>stratum-egress-proxy@.service:35"]
    end
    HARD["every unit: NoNewPrivileges and ProtectSystem strict<br/>stratum-hub.service:48"]
    SHARE["hub and sidecar relay share one state directory<br/>and must run as the same user<br/>stratum-hub.service:71"]
    SCR["stratum-instance installs and enables stratum-egress-proxy@instance<br/>stratum-instance:120"]
    HARD --> GW
    HARD --> HUB
    HARD --> REL
    HARD --> SRL
    HARD --> EGP
    SHARE --> HUB
    SHARE --> SRL
    SCR --> EGP
```

**What it shows.** The five host units shipped here, what each executes, and what they have in common. The hub and the sidecar relay share a systemd state directory and so must run as the same user, or systemd re-owns it at each start. The egress proxy is a template unit with one instance per node, serving a socket named for the instance. Its arguments come from `STRATUM_EGRESS_PROXY_ARGS` (`deploy/host/stratum-egress-proxy@.service:35`): an allowlist file by default, or, on a single-operator node, `--allow-any-public-host`, which the host README documents since the 19 December amendment to D09 (`deploy/host/README.md:672`).

**Why it is this way.** The hub runs as root on purpose, to give each socket to the workspace user, read root-owned environment files, and start each child as the user its entry names; the comment says a child left as root is root, and every server entry should name an unprivileged user (`deploy/host/stratum-hub.service:15`). A unit that runs a daemon can fail the start on its own check: the gateway's `ExecStartPre` runs `check` against its configuration (`deploy/host/stratum-gateway.service:31`).

**Debt:** the instance-lock crate offers `RestartPreventExitStatus=75` as a way for a unit to tell a duplicate from a fault (`crates/stratum-instance-lock/src/lib.rs:56`), and the host README tells the operator to add it to a unit that should not retry (`deploy/host/README.md:696`). None of the shipped units sets it (`deploy/host/stratum-gateway.service:33`, `deploy/host/stratum-egress-proxy@.service:36`), so they leave the choice to the operator and a duplicate refused with status 75 restarts like any failure until it is added.

## OP-06.2 Instance lifecycle

```mermaid
stateDiagram-v2
    [*] --> Absent: no instance file
    Absent --> Checked: file valid, no clash with other files
    Absent --> Refused: file or directory not root-owned, link, bad key
    Checked --> Refused: another file shares a port, project, directory or user
    Checked --> HostPrepared: stratum-instance host prepare
    HostPrepared --> NodeRunning: node up, config resolved loopback only
    NodeRunning --> TenantRunning: tenant up on the tenant daemon
    NodeRunning --> Refused: resolved config reaches beyond loopback
    TenantRunning --> NodeRunning: tenant down
    NodeRunning --> HostPrepared: node down
    HostPrepared --> Undone: host undo
    Undone --> Absent: file removed
    note right of Checked
        stratum-instance:528 check_all,
        every command runs it first
    end note
    note right of NodeRunning
        stratum-instance:853 do_compose,
        refusal at stratum-instance:878
    end note
    note right of Undone
        undo host is refused while another instance
        shares the tenant user, stratum-instance:910
    end note
```

**What it shows.** The life of one instance as the wrapper sees it. Every subcommand begins by checking all instance files together, not only the selected one, so one node's mistake stops another's start. A start is refused when the resolved Compose configuration publishes a port on any address but the host's loopback address or puts a service on the host's network.

**Why it is this way.** Two nodes on one host must not be started with each other's ports, projects, directories or users, and the wrapper names none of them: everything host-specific is in the instance files (`deploy/host/stratum-instance:17`). It runs every Compose command as the instance's own user with a clean environment, because Compose prefers the caller's environment to the env file (`deploy/host/stratum-instance:587`). A wrong spelling of a key is refused, so a misspelt port cannot silently fall back to a Compose default (`deploy/host/stratum-instance:43`).

**Invariant:** when the node service is started, a resolved administrator listener that is a definite exposure or a certain start failure is refused unless the instance file sets `STRATUM_ALLOW_ADMIN_LISTEN=1`; other deviations from the alias are warnings, and a release whose `compose.yml` has no alias is not checked (`deploy/host/stratum-instance:825-840`).

## OP-06.3 Host script stages

```mermaid
sequenceDiagram
    participant OP as operator or stratum-deploy
    participant IW as stratum-instance<br/>stratum-instance:889
    participant HS as stratum-host.sh<br/>stratum-host.sh:3239
    participant ST as state file<br/>stratum-host.sh:18
    OP->>IW: host prepare
    IW->>IW: options come from the instance file, not the command line (stratum-instance:899)
    IW->>HS: exec with caller environment removed (stratum-instance:960)
    HS->>HS: must be root, commands present (stratum-host.sh:1726)
    HS->>ST: open the state file read-write (stratum-host.sh:1734)
    Note over HS: prepare is items 1 to 6 and 8, each<br/>checked first and created only if missing,<br/>stratum-host.sh:1735
    HS->>HS: cgroups, tenant user, subordinate ranges, lingering (stratum-host.sh:1735)
    HS->>HS: tenant daemon, bridge directories (stratum-host.sh:1742)
    HS->>ST: record what was created (stratum-host.sh:1745)
    Note over HS,ST: add-slots is item 7, a separate command,<br/>stratum-host.sh:1869
    OP->>IW: host undo
    IW->>HS: reverse what was recorded, in reverse order (stratum-host.sh:2240)
```

**What it shows.** How a host preparation reaches the script. The wrapper takes the user, project, bridge and slot values from the instance file and refuses them as command-line options, so the instance file is the one source of those values. `prepare` checks each item first and creates only what is missing; `undo` reverses what the state file recorded.

**Why it is this way.** The state file lets `undo` remove only what the script itself created and never what was already there. The state file must be a regular file owned by root, not a link (`deploy/host/stratum-host.sh:376`). The script is bash, relies on arrays and `[[ ]]`, and names no user, address or path of any host (`deploy/host/stratum-host.sh:6`).

**Invariant:** the node account's own daemon is "checked, never changed": the script does not alter the node user, and a prepare that cannot find it stops (`deploy/host/stratum-host.sh:1732`).

## OP-06.4 Lock and stale sockets

```mermaid
sequenceDiagram
    participant SV as a service binding Unix sockets
    participant LK as InstanceLock acquire<br/>crates/stratum-instance-lock/src/lib.rs:107
    participant KN as kernel flock
    participant SK as socket file
    SV->>LK: acquire the lock file beside the socket (lib.rs:107)
    LK->>KN: open without following links, then lock (lib.rs:107)
    alt another process holds the lock
        KN-->>LK: would block
        LK-->>SV: AlreadyServed, nothing created or removed
        SV->>SV: exit status 75 (lib.rs:172)
    else the lock is free
        KN-->>LK: held
        Note over LK: a lock file with no holder is stale<br/>and never blocks a restart, lib.rs:9
        LK-->>SV: guard
        SV->>SK: create, replace or remove the socket (lib.rs:15)
        Note over SV,SK: remove the socket only while the lock<br/>is held, on the exit path included, lib.rs:15
    end
```

**What it shows.** The rule for any service that binds a Unix socket: take the lock before touching any socket path, remove a socket only while holding it, and when it is held by another process remove nothing and exit with status 75. The kernel drops the lock when its holder exits, so a crash leaves nothing to clear and a free lock means every socket beside it is stale.

**Why it is this way.** Whether a service is already listening cannot be learnt by connecting to its socket, because a process without the right capability cannot connect to a socket another user owns and a live socket looks dead (`crates/stratum-instance-lock/src/lib.rs:5`). The lock file is `<socket path>.lock` beside the socket (`crates/stratum-instance-lock/src/lib.rs:179`).

**Invariant:** a symbolic link at the lock path is refused rather than followed (`crates/stratum-instance-lock/src/lib.rs:115`).

**Debt:** the lock does not protect against a process that predates it: an old binary and a new one can overlap for the moment of a restart (`crates/stratum-instance-lock/src/lib.rs:22`).

## OP-06.5 Memory provisioning

```mermaid
sequenceDiagram
    participant OP as operator
    participant MP as stratum-memory-provision.sh<br/>stratum-memory-provision.sh:1
    participant PG as postgres container
    participant PW as password file
    OP->>MP: container, owner key, secrets directory
    MP->>MP: owner key must be 64 lowercase hex (stratum-memory-provision.sh:14)
    MP->>MP: role and database named from the first 16 hex digits (stratum-memory-provision.sh:20)
    MP->>PW: create a 0600 password file if absent (stratum-memory-provision.sh:25)
    MP->>PG: turn every statement-logging path off for this session (stratum-memory-provision.sh:53)
    MP->>PG: create or alter the role with the password, no superuser (stratum-memory-provision.sh:64)
    MP->>PG: create the database owned by the role (stratum-memory-provision.sh:76)
    MP->>PG: revoke all from public, grant to the role (stratum-memory-provision.sh:84)
    MP->>PG: create the ruvector extension, tolerated if missing (stratum-memory-provision.sh:90)
```

**What it shows.** What provisioning does for one member. It makes a role and a database named for the member, writes a password file readable only by its owner, and removes everyone else's right to connect. The password travels as SQL text, so before any statement that carries it the session turns off every server-log path for statement text, and a refused setting ends the session before the password statement is sent.

**Why it is this way.** PostgreSQL grants connect and temporary rights on a new database to every role, so the `REVOKE` is the isolation and a failure of it must stop the script, which `set -e` does (`deploy/stratum-memory-provision.sh:80`). The extension is created in a separate call because an image without it is tolerated, with a warning, and the database is still isolated (`deploy/stratum-memory-provision.sh:88`). The matching backup script is ND-07.5.

**Invariant:** the script never takes the password from an argument or the environment; it is read from the 0600 file (`deploy/stratum-memory-provision.sh:25-31`, `deploy/stratum-memory-provision.sh:49`).

## OP-06.6 GPU host layout

```mermaid
flowchart TB
    OPR["the one trusted operator, by socket owner<br/>gcpu.toml:3"]
    SOCK["hub socket: mode 600, directory 0711<br/>gcpu.toml:4"]
    HUBU["stratum-hub unit: no network, AF_UNIX only,<br/>device policy closed<br/>stratum-gcpu.service:22"]
    SRV["server gcpu: one connection at a time,<br/>idle timeout 300 s<br/>gcpu.toml:13"]
    DEVS["three GPU device nodes allowed read-write<br/>stratum-gcpu.service:25"]
    LIM["MemoryMax 2G, TasksMax 128, no core dumps<br/>stratum-gcpu.service:31"]
    PROBE["probe.sh: create, exec cat, destroy, over the socket<br/>probe.sh:22"]
    ROUTES["loom-routes.toml: two loopback routes<br/>for the model gateway<br/>loom-routes.toml:2"]
    OPR --> SOCK
    SOCK --> HUBU
    HUBU --> SRV
    HUBU --> DEVS
    HUBU --> LIM
    PROBE --> SOCK
    ROUTES -.-> OPR
```

**What it shows.** A private GPU sandbox on its own host. A hub runs with no network and only the Unix address family, serves one socket owned by one trusted operator, and starts one sandbox server per connection with a single connection allowed. The probe script opens the socket, creates an encrypted sandbox with a file, reads the file back and destroys the sandbox.

**Why it is this way.** The unit denies every device but three and caps memory and tasks, so a sandbox that goes wrong cannot take the host's GPU or memory (`deploy/gcpu/stratum-gcpu.service:25`). The route fragment declares two loopback model routes and, since D27, one tool route for the Loom's corpus tools, each granted to intended members separately, and it is a fragment, not a whole gateway configuration (`deploy/gcpu/loom-routes.toml:1`, `deploy/gcpu/loom-routes.toml:32`).

**Debt:** `socket_owner` in the hub configuration is a placeholder comment, "set this to the one trusted operator's uid before installation" (`deploy/gcpu/gcpu.toml:1`); nothing in the cited files checks that it was changed from the shipped value.
