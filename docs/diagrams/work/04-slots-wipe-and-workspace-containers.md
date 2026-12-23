---
id: WK-04
title: Slots, wipe and workspace containers
area: work
governing:
  - docs/expectations/step-3b.md
  - docs/expectations/step-4b-profile.md
  - docs/design/ADR.md
adrs: [D06, D09]
sources:
  - crates/stratum-runner/src/slots/mod.rs
  - crates/stratum-runner/src/slots/marker.rs
  - crates/stratum-runner/src/slots/ops.rs
  - crates/stratum-runner/src/wipe/mod.rs
  - crates/stratum-runner/src/wipe/check.rs
  - crates/stratum-runner/src/wipe/walk.rs
  - crates/stratum-runner/src/workspaces.rs
  - crates/stratum-runner/src/egress_dir.rs
  - crates/stratum-runner/src/service.rs
  - crates/stratum-runner/src/cli.rs
  - crates/stratum-controller/src/work/slots.rs
  - crates/stratum-controller/src/api/workspace.rs
  - docs/design/ADR.md
  - deploy/README.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

A tenant's workspace is an ext4 filesystem the host mounted at `<workspace root>/<slot>`, its root owned by the job user with mode 0700 (`crates/stratum-runner/src/slots/mod.rs:1`). The runner is container UID 0 with every capability dropped, so it can read a slot's facts but not its contents. Everything that must look inside a slot therefore runs as a one-off container made from the runner's own image, with only the slot, its member directories and one report file mounted (`crates/stratum-runner/src/wipe/mod.rs:1`, `crates/stratum-runner/src/slots/ops.rs:910`). Two such containers exist: `check-slot` counts entries and reads the filesystem, `wipe-slot` deletes (`crates/stratum-runner/src/wipe/mod.rs:824`, `crates/stratum-runner/src/wipe/mod.rs:803`).

Authority over a slot is a marker the runner writes beside it, naming node, owner and generation. The controller holds the matching row in its store and reconciles the two against what the runner reports on `/v1/info` (`crates/stratum-controller/src/work/slots.rs:846`). The runner refuses to mount, reserve or wipe a slot whose marker disagrees with the request, so a restored store cannot hand one member's data to another (`crates/stratum-runner/src/slots/ops.rs:502`).

The second half of the topic is the interactive workspace worker, one persistent container per member and generation with the slot mounted read-write at `/workspace`. `ensure_workspace` repeats the slot checks before it reuses or creates a worker, and it chooses which host directories follow the slot and which follow the owner (`crates/stratum-runner/src/workspaces.rs:409`, `crates/stratum-runner/src/workspaces.rs:652`). The egress bridge directory a job may be given is made by the runner too, and is covered last (`crates/stratum-runner/src/egress_dir.rs:129`).

Not covered: the job profile and the start gate (WK-03), project mounts and the stale-worker sweep with its held-worker refusals (WS-09), the store's slot table, and the PTY relay in `workspaces.rs`.

## For the business

Each member who has a workspace is given a private disk of their own. Before it is handed over, the node proves the disk is empty and clean, and it writes a label beside it saying whose it is. Every later use checks the label and checks that the disk is still the same size and, where the platform can tell, the same disk. If anything disagrees, the node refuses to use it and tells the administrator, rather than risk showing one member another's files.

When a member leaves, the disk is wiped by a separate short-lived process that deletes everything, including hidden permissions and attributes, and removes the label only once it has checked, as far as the platform allows, that the disk it emptied was the right one. A wipe that stops half way leaves the label saying so, and the disk stays out of use until the wipe is run again.

The member's interactive workspace is one long-lived container on that disk. If the administrator changes the workspace image or tightens a limit, the next time the member connects the old container is replaced. The node also prepares the private folder through which a job reaches the internet, and checks it before every use.

## WK-04.1 Slot life

```mermaid
stateDiagram-v2
    [*] --> Free : runner lists a slot with no marker
    [*] --> Quarantined : runner lists a slot that carries a marker
    Free --> Reserved : reserve_slot for an owner and generation
    Reserved --> Assigned : runner marker written and recorded
    Reserved --> Assigned : marker found already written
    Assigned --> WipePending : release of a departed member
    Reserved --> WipePending : release of a departed member
    WipePending --> Free : wipe finishes
    WipePending --> Quarantined : wipe answered workspace_mismatch
    Quarantined --> Quarantined : wipe answered workspace_mismatch
    Quarantined --> Assigned : administrator reinstate when marker and filesystem match
    Free --> Quarantined : a marker is found on a free slot
    Reserved --> Quarantined : another marker or a refused reserve
    Assigned --> Quarantined : marker or filesystem problem, or the slot missing
    Quarantined --> Free : administrator wipe
    note right of Reserved
        reserve_slot at crates/stratum-controller/src/work/slots.rs:1181
        assign after the answer at crates/stratum-controller/src/work/slots.rs:724
        assign after a crash at crates/stratum-controller/src/work/slots.rs:1077
    end note
    note right of Quarantined
        plan arms at crates/stratum-controller/src/work/slots.rs:872
        and crates/stratum-controller/src/work/slots.rs:876
        and crates/stratum-controller/src/work/slots.rs:887
        and crates/stratum-controller/src/work/slots.rs:892
        wipe needs wipe_pending or quarantined, crates/stratum-controller/src/work/slots.rs:26
    end note
    note right of WipePending
        release route doc at crates/stratum-controller/src/api/workspace.rs:7
        release call at crates/stratum-controller/src/api/workspace.rs:685
        wipe finished at crates/stratum-controller/src/api/workspace.rs:430
        mismatch answer table at crates/stratum-controller/src/api/workspace.rs:47
    end note
    note right of Assigned
        reinstate at crates/stratum-controller/src/api/workspace.rs:773
        slot missing arm at crates/stratum-controller/src/work/slots.rs:887
        first sight of a slot at crates/stratum-controller/src/work/slots.rs:1022
    end note
```

**What it shows.** The five rows the controller keeps. The reconcile `plan` maps a row's state, its holder and what the runner reports for the slot to one act: keep, finish the reserve, record the slot assigned, or quarantine it (`crates/stratum-controller/src/work/slots.rs:846`). `wipe_pending` and `quarantined` rows are never touched by the reconcile, because a wipe refuses a wrong marker itself (`crates/stratum-controller/src/work/slots.rs:901`). A reserved slot that the runner refuses on what it holds, or on size, is quarantined with its owner cleared and the next free candidate is tried, up to sixteen times, unless another slot already names that owner and generation (`crates/stratum-controller/src/work/slots.rs:109`, `crates/stratum-controller/src/work/slots.rs:795`).

**Why it is this way.** D06 puts the intended change in the store before the effect, and the runner's marker is the effect. The two can part in a crash, so the plan's `Assign` arm records a reservation the runner finished but the store did not (`crates/stratum-controller/src/work/slots.rs:876`). No lock is held across the runner's reserve, which can run up to 90 seconds: the slot is placed in a set of slots being reserved instead, and step 1 and step 3 of `finish_reservation` each take the owner lock then the slot lock (`crates/stratum-controller/src/work/slots.rs:633`, `crates/stratum-controller/src/work/slots.rs:663`). The reconcile takes them in the same order (`crates/stratum-controller/src/work/slots.rs:1052`).

**Invariant:** a second reserve of a slot already being reserved is refused by the claim on the in-flight set, so one slot never has two reserves out at once (`crates/stratum-controller/src/work/slots.rs:525`).

## WK-04.2 Marker checks before a slot is used

```mermaid
flowchart TB
    BZ["slot busy: a wipe reads as marker mismatch, a reserve or check as conflict<br/>crates/stratum-runner/src/slots/ops.rs:511"] --> R
    R["read marker, opened relative to markers directory with NOFOLLOW<br/>crates/stratum-runner/src/slots/marker.rs:285"]
    R -->|absent| MM
    R --> U1{"regular file, at most 4096 bytes, parses, coherent"}
    U1 -->|no| UN["Unreadable<br/>crates/stratum-runner/src/slots/marker.rs:318"]
    U1 -->|yes| N{"marker node is this node"}
    N -->|no| ON["OtherNode<br/>crates/stratum-runner/src/slots/marker.rs:322"]
    N -->|yes| ID{"owner and generation match the request,<br/>no wipe begun<br/>crates/stratum-runner/src/slots/ops.rs:523"}
    ID -->|no| MM["409 workspace_mismatch, field marker<br/>crates/stratum-runner/src/slots/ops.rs:524"]
    ID -->|yes| F["probe the slot's facts<br/>crates/stratum-runner/src/slots/ops.rs:526"]
    F --> P1{"mount point<br/>crates/stratum-runner/src/slots/mod.rs:275"}
    P1 -->|no| X["NotMounted"]
    P1 -->|yes| P2{"ext4<br/>crates/stratum-runner/src/slots/mod.rs:278"}
    P2 -->|no| X2["NotExt4"]
    P2 -->|yes| P3{"root owned by uid 65532<br/>crates/stratum-runner/src/slots/mod.rs:281"}
    P3 -->|no| X3["WrongOwner"]
    P3 -->|yes| P4{"size equals the marker's<br/>crates/stratum-runner/src/slots/mod.rs:285"}
    P4 -->|no| X4["SizeChanged"]
    P4 -->|yes| P5{"fsid equals the marker's, when it recorded one<br/>crates/stratum-runner/src/slots/mod.rs:288"}
    P5 -->|no| X5["FilesystemChanged"]
    P5 -->|yes| OK["slot may be mounted<br/>crates/stratum-runner/src/slots/ops.rs:530"]
    OK --> D{"tenant daemon's view already shown to agree,<br/>and runner's view unchanged<br/>crates/stratum-runner/src/slots/ops.rs:586"}
    D -->|yes| M["mount with no check container"]
    D -->|no| C["run one check container, compare<br/>crates/stratum-runner/src/slots/ops.rs:594"]
```

**What it shows.** The checks a create or an ensure makes before it will mount a slot, in the order the code makes them. A marker is read through a descriptor of `markers/` with `O_NOFOLLOW` and a size cap, and anything but a small regular file that parses and is coherent for its slot is `Unreadable` (`crates/stratum-runner/src/slots/marker.rs:285`). Filesystem problems are reported in a fixed order: not mounted, not ext4, wrong owner, size changed, filesystem changed (`crates/stratum-runner/src/slots/mod.rs:274`). A busy slot is refused first: a wipe in flight reads as a marker mismatch, and a reserve or check in flight as a conflict (`crates/stratum-runner/src/slots/ops.rs:511`).

**Why it is this way.** The runner checks a slot through its own mount namespace and the tenant daemon binds it through the daemon's, so the two views can differ. A reserve compares them with a check container. After that, the comparison is repeated only when the runner restarts or its own view of the slot changes, so a job is not preceded by a container each time (`crates/stratum-runner/src/slots/ops.rs:586`, `crates/stratum-runner/src/slots/ops.rs:602`). The daemon-view test passes when either side has no filesystem identity, because some platforms give none (`crates/stratum-runner/src/slots/mod.rs:308`).

**Debt:** `confirm_daemon_view` cannot see a change in the daemon's mount namespace alone, with the runner's view left as it was; its own documentation says the runner and daemon must both be restarted after slots are mounted or unmounted on the host (`crates/stratum-runner/src/slots/ops.rs:569`, `crates/stratum-runner/src/slots/ops.rs:586`).

## WK-04.3 Reserve and wipe at the runner

```mermaid
sequenceDiagram
    autonumber
    participant CT as controller
    participant RN as runner slot code
    participant OC as one-off container
    participant MK as marker directory
    CT->>RN: reserve slot for owner and generation (crates/stratum-runner/src/slots/ops.rs:683)
    RN->>RN: mark the slot busy for a reserve (crates/stratum-runner/src/slots/ops.rs:685)
    RN->>MK: read marker, absent leads to the unmarked path (crates/stratum-runner/src/slots/ops.rs:709)
    RN->>OC: run check-slot with the member directories (crates/stratum-runner/src/slots/ops.rs:724)
    OC-->>RN: report file (crates/stratum-runner/src/slots/marker.rs:462)
    RN->>RN: entries zero, root clean, each member directory clean (crates/stratum-runner/src/slots/ops.rs:725)
    RN->>RN: daemon view agrees, size and fsid unchanged, room for the minimum (crates/stratum-runner/src/slots/ops.rs:760)
    RN->>MK: write marker, temp file, sync, rename, sync directory (crates/stratum-runner/src/slots/marker.rs:381)
    RN-->>CT: Reserved with sizes (crates/stratum-runner/src/slots/ops.rs:806)
    CT->>RN: wipe slot, expecting owner and generation or quarantined (crates/stratum-runner/src/slots/ops.rs:846)
    RN->>RN: unless quarantined, marker must be absent, the expected one, or wipe-only (crates/stratum-runner/src/slots/ops.rs:271)
    RN->>RN: take owner turns in key order, refuse while a container exists (crates/stratum-runner/src/slots/ops.rs:868)
    RN->>MK: record wipe begun before any container starts (crates/stratum-runner/src/slots/ops.rs:898)
    RN->>OC: run wipe-slot with the member directories (crates/stratum-runner/src/slots/ops.rs:910)
    OC-->>RN: report file (crates/stratum-runner/src/slots/marker.rs:462)
    RN->>RN: report covers every directory, nothing blocked, same filesystem before and after (crates/stratum-runner/src/slots/ops.rs:400)
    RN->>MK: delete marker (crates/stratum-runner/src/slots/ops.rs:408)
    RN-->>CT: Wiped with entries removed (crates/stratum-runner/src/slots/ops.rs:425)
```

**What it shows.** A reserve reaches the check container only when no marker exists; a marker that already names the owner and generation just has its filesystem checked again and its sizes answered (`crates/stratum-runner/src/slots/ops.rs:695`, `crates/stratum-runner/src/slots/ops.rs:709`). The check also refuses a root that carries a previous owner's extended attributes, ACLs, inode flags or a mode other than 0700, and a member directory that is not empty and clean, both as `not_empty` (`crates/stratum-runner/src/slots/ops.rs:731`, `crates/stratum-runner/src/slots/ops.rs:744`). A wipe is refused while any container of the marker's owner or the expected owner exists in any state, or any container is labelled with or mounts the slot (`crates/stratum-runner/src/slots/ops.rs:976`).

**Why it is this way.** The marker is the only record the runner trusts, so it is written last in a reserve and deleted last in a wipe. A wipe takes the owners' turns only while it looks for their containers, then marks the slot busy and releases them, so a long wipe never delays an enforcement stop, and it re-reads the marker after taking the busy flag in case a reserve or wipe finished meanwhile (`crates/stratum-runner/src/slots/ops.rs:862`, `crates/stratum-runner/src/slots/ops.rs:872`). A create holds its owner's turn, so a wipe either finds the create's container or the create is refused as a marker mismatch (`crates/stratum-runner/src/slots/ops.rs:512`).

**Invariant:** the marker is deleted only when the report speaks of every member directory asked for, names no blocked entry, shows every directory emptied, and the report's filesystem agrees with the runner's view before the wipe and now: the same filesystem identity where the platform gives one, and ext4 alone where it gives none (`crates/stratum-runner/src/slots/ops.rs:360`, `crates/stratum-runner/src/slots/ops.rs:368`, `crates/stratum-runner/src/slots/ops.rs:384`, `crates/stratum-runner/src/slots/ops.rs:400`, `crates/stratum-runner/src/slots/mod.rs:339`, `crates/stratum-runner/src/slots/mod.rs:340`, `crates/stratum-runner/src/slots/ops.rs:408`).

**Invariant:** owner turns are taken in sorted key order, so two wipes never wait on each other (`crates/stratum-runner/src/slots/ops.rs:860`, `crates/stratum-runner/src/slots/ops.rs:866`).

**Invariant:** the reserve, the wipe and the worker all take a slot's member directories from one function, so the path named for the wipe is the path named for the worker (`crates/stratum-runner/src/slots/ops.rs:723`, `crates/stratum-runner/src/slots/ops.rs:909`, `crates/stratum-runner/src/workspaces.rs:662`).

A wipe aimed at an owner also requires the filesystem that owner's marker recorded. A quarantined wipe skips the marker check altogether, accepts an unreadable marker or another node's, and has no recorded filesystem to compare (`crates/stratum-runner/src/slots/ops.rs:271`, `crates/stratum-runner/src/slots/ops.rs:882`). Where no readable marker exists, `record_wipe_begun` writes a wipe-only marker naming nobody over whatever is at the name, so a half-finished wipe is never reserved or mounted (`crates/stratum-runner/src/slots/ops.rs:940`).

## WK-04.4 The wipe walk inside the container

```mermaid
flowchart TB
    O["open the slot's root: a directory of this user,<br/>on a mount the kernel names,<br/>handle and opened descriptor the same inode<br/>crates/stratum-runner/src/wipe/walk.rs:1169"]
    O --> L["read one directory stream,<br/>removing each entry as it is read<br/>crates/stratum-runner/src/wipe/walk.rs:1061"]
    L --> E{"entry examined by statx<br/>crates/stratum-runner/src/wipe/walk.rs:882"}
    E -->|"other mount or mount id unknown"| B1["stop: mount_point or mount_id_unavailable<br/>crates/stratum-runner/src/wipe/walk.rs:870"]
    E -->|"not a directory, link included"| U["unlinkat the name, never the target<br/>crates/stratum-runner/src/wipe/walk.rs:1157"]
    E -->|"root-level lost+found of another owner"| K["kept, not counted<br/>crates/stratum-runner/src/wipe/walk.rs:902"]
    E -->|"directory"| RM{"rmdir succeeds"}
    RM -->|yes| L
    RM -->|"not empty, another owner"| B2["stop: not_owned<br/>crates/stratum-runner/src/wipe/walk.rs:912"]
    RM -->|"not empty, this user"| RP0["repair owner rwx if its owner removed it<br/>crates/stratum-runner/src/wipe/walk.rs:930"]
    RP0 --> DP{"already at the depth bound"}
    DP -->|no| EN["open, recheck, enter<br/>crates/stratum-runner/src/wipe/walk.rs:1138"]
    DP -->|yes| HO["rename it, replacing nothing,<br/>to a hoisted name in the root<br/>crates/stratum-runner/src/wipe/walk.rs:1032"]
    EN --> L
    HO --> L
    L --> Z{"a reading from the beginning shows nothing<br/>crates/stratum-runner/src/wipe/walk.rs:1078"}
    Z -->|yes| FN["clear root attributes and flags,<br/>mode set to 0700 and read back,<br/>filesystem synchronised<br/>crates/stratum-runner/src/wipe/walk.rs:1226"]
    FN --> RP["report emptied with filesystem identity"]
```

**What it shows.** The walk holds a fixed number of descriptors and a bounded amount of memory whatever the tree's width or depth. It never keeps a list of names: it reads a stream, removing each entry, and when the stream ends reads the directory again from its start, because only a reading that shows nothing proves a directory empty (`crates/stratum-runner/src/wipe/walk.rs:1078`). An empty directory is removed with `rmdir` without being opened, and one found deeper than the bound is moved to the slot's root with `renameat2` and emptied later from depth one (`crates/stratum-runner/src/wipe/walk.rs:907`, `crates/stratum-runner/src/wipe/walk.rs:1133`). The root is the one inode of the previous owner that stays, so it is cleaned of attributes, flags and mode, read back, and only then is the filesystem synchronised (`crates/stratum-runner/src/wipe/walk.rs:1220`, `crates/stratum-runner/src/wipe/walk.rs:1234`).

**Why it is this way.** The walk is the Step 3a purge walk copied so that code stays as reviewed (`crates/stratum-runner/src/wipe/walk.rs:3`). It runs as the job user on a tree its owner chose, so every step is relative to a descriptor and never follows a link. A blocked entry is a tenant's file name, so it is printed through a function that escapes control, invisible and direction-changing characters and is never logged (`crates/stratum-runner/src/wipe/walk.rs:635`, `crates/stratum-runner/src/slots/ops.rs:300`). The walk stops at the first entry it cannot remove and reports it, and every removal is one system call, so a wipe killed at any point leaves a slot that a second run empties.

## WK-04.5 Ensure a workspace worker

```mermaid
sequenceDiagram
    autonumber
    participant CT as controller
    participant RN as runner
    participant DM as tenant daemon
    CT->>RN: POST workspaces ensure for owner, generation and slot (crates/stratum-runner/src/workspaces.rs:409)
    RN->>RN: refuse if no workspace image is configured (crates/stratum-runner/src/workspaces.rs:413)
    RN->>RN: take the owner's turn (crates/stratum-runner/src/workspaces.rs:419)
    RN->>RN: check the owned slot, marker and facts (crates/stratum-runner/src/workspaces.rs:421)
    RN->>DM: confirm the daemon's view of the slot (crates/stratum-runner/src/workspaces.rs:423)
    RN->>DM: image present, declares no volume (crates/stratum-runner/src/workspaces.rs:425)
    RN->>RN: build the spec from slot, sockets and ceilings (crates/stratum-runner/src/workspaces.rs:447)
    RN->>DM: inspect the named worker (crates/stratum-runner/src/workspaces.rs:454)
    alt identity, mounts, config and limits all agree
        RN-->>CT: reused true (crates/stratum-runner/src/workspaces.rs:475)
    else differs
        RN->>DM: force remove, or hold the owner (crates/stratum-runner/src/workspaces.rs:492)
    end
    RN->>DM: create, start (crates/stratum-runner/src/workspaces.rs:554)
    RN->>RN: read the cgroup limit files back (crates/stratum-runner/src/workspaces.rs:568)
    alt limits not applied
        RN->>DM: force remove, refuse with workspace_unavailable limits (crates/stratum-runner/src/workspaces.rs:571)
    else applied
        RN-->>CT: reused false (crates/stratum-runner/src/workspaces.rs:516)
    end
```

**What it shows.** Ensure repeats the slot checks of WK-04.2 under the owner's turn, then reuses the running worker or replaces it. A worker is reused only when its labels name the owner, generation, slot, role and profile version, it is running, its bind mounts and configuration (image, limits, tmpfs sizes, open-file limit) match the spec built now, and the cgroup files do not read as a mismatch (`crates/stratum-runner/src/workspaces.rs:87`, `crates/stratum-runner/src/workspaces.rs:474`). A worker made under another configuration is never reused: an operator who changes the image or tightens a limit does not leave the old worker running under the new setting (`crates/stratum-runner/src/workspaces.rs:466`, `crates/stratum-runner/src/workspaces.rs:470`).

**Why it is this way.** A daemon without cgroup delegation drops limits without a word, and a worker that runs for days must not be the one place they are never read back, so a fresh worker whose limits do not read as applied is removed as a job is (`crates/stratum-runner/src/workspaces.rs:568`). The same read is treated differently for a worker that already exists: where the files cannot be read, an existing worker is kept and only a read that succeeds and differs recreates it, while a fresh worker in that state is removed (`crates/stratum-runner/src/workspaces.rs:472`, `crates/stratum-runner/src/workspaces.rs:595`). A create the daemon refuses because a bind source is missing becomes a 409 `mount_source_missing` naming the setting rather than a worker without the mount, since that worker would differ from the spec every later ensure computes and be rebuilt on each attach (`crates/stratum-runner/src/workspaces.rs:607`). The worker is the tenant-scoped session host that D09 adopts (`docs/design/ADR.md:36`).

The worker's removal, the held-worker refusal and the start sweep that applies the same removal at boot belong to WS-09.

## WK-04.6 What a slot isolates and what follows the owner

```mermaid
flowchart TB
    subgraph SLOT["follows the slot, wiped with it"]
        S0["slot filesystem at /workspace<br/>crates/stratum-runner/src/workspaces.rs:6"]
        S1["cache directory<br/>crates/stratum-runner/src/workspaces.rs:688"]
        S2["credentials directory<br/>crates/stratum-runner/src/workspaces.rs:689"]
        S3["member-made skills directory<br/>crates/stratum-runner/src/workspaces.rs:690"]
    end
    subgraph OWNER["follows the owner, outside the slot"]
        O1["per-owner sockets directory, with a bindings root<br/>crates/stratum-runner/src/workspaces.rs:675"]
        O2["per-owner skills directory, with a bindings root<br/>crates/stratum-runner/src/workspaces.rs:679"]
        O3["memory socket and gateway socket<br/>crates/stratum-runner/src/workspaces.rs:653"]
        O4["project mounts, WS-09<br/>crates/stratum-runner/src/workspaces.rs:694"]
    end
    subgraph SHARED["one for the node"]
        N1["egress socket, telemetry and sidecar directories, floor file<br/>crates/stratum-runner/src/workspaces.rs:670"]
    end
    SL["slot name"] --> M["member_dirs for the slot<br/>crates/stratum-runner/src/workspaces.rs:662"]
    M --> S1
    M --> S2
    M --> S3
    OW["owner key in hex"] --> OS["owner_socket: dir, owner hex, file<br/>crates/stratum-runner/src/workspaces.rs:1114"]
    OS --> O1
    OS --> O2
    OS --> O3
    BR["bindings root, when configured<br/>crates/stratum-runner/src/workspaces.rs:676"] --> OS
    WP["wipe and check containers mount the same three directories<br/>crates/stratum-runner/src/slots/ops.rs:909"] --> M
```

**What it shows.** The mounts a worker is given fall in three groups. The cache, credentials and member-skills directories are per slot: they are found by slot name, and a wipe of the slot empties the same paths (`crates/stratum-runner/src/workspaces.rs:684`). The memory socket, the gateway socket, the sockets directory and the skills directory are per owner, found as `<dir>/<owner hex>/<file>`, so a worker is given its own owner's socket and no other (`crates/stratum-runner/src/workspaces.rs:1114`). The project mounts are keyed by the owner the ensure names, never by the slot, so a slot handed to another member brings that member's entries only (`crates/stratum-runner/src/workspaces.rs:692`).

**Why it is this way.** The per-owner bindings root has the layout `ROOT/<owner hex>/{skills,sockets}` and replaces the single shared skills directory: with a root configured the worker's skills directory is `<root>/<owner hex>/skills` and its member-apps directory `<root>/<owner hex>/sockets`; without one the skills directory falls back to the shared one and no member-apps directory exists (`crates/stratum-runner/src/workspaces.rs:675`, `crates/stratum-runner/src/workspaces.rs:679`). The runner refuses to start with a bindings root and a shared skills directory together, or with a root that overlaps another mounted path (`crates/stratum-runner/src/cli.rs:326`, `crates/stratum-runner/src/cli.rs:341`). A slot's isolation is therefore of data (the filesystem and the three member directories) and of reach (per-owner sockets), and the two are keyed differently.

## WK-04.7 The egress bridge directory

```mermaid
flowchart TB
    A["create asks for egress, or the egress service asks the runner<br/>crates/stratum-runner/src/service.rs:660<br/>crates/stratum-runner/src/service.rs:1270"] --> P["prepare for the lease<br/>crates/stratum-runner/src/egress_dir.rs:129"]
    P --> R["open the bridge: directory, NOFOLLOW<br/>crates/stratum-runner/src/egress_dir.rs:103"]
    R --> RF{"owner is the runner or root,<br/>not writable by group or others<br/>crates/stratum-runner/src/egress_dir.rs:183"}
    RF -->|no| F1["BridgeFault, 409 conflict<br/>crates/stratum-runner/src/egress_dir.rs:250"]
    RF -->|yes| MK["mkdirat the lease directory, mode 0770<br/>crates/stratum-runner/src/egress_dir.rs:137"]
    MK --> OP["openat NOFOLLOW, check the descriptor<br/>crates/stratum-runner/src/egress_dir.rs:141"]
    OP --> EF{"directory, owned by the runner, not world-writable<br/>crates/stratum-runner/src/egress_dir.rs:198"}
    EF -->|no| F2["BridgeFault, 409 conflict<br/>crates/stratum-runner/src/egress_dir.rs:250"]
    EF -->|yes| MT["mounted read-only into the job<br/>crates/stratum-runner/src/service.rs:664"]
    MT --> RM["removed after the container is gone:<br/>the socket, then the directory<br/>crates/stratum-runner/src/egress_dir.rs:163"]
```

**What it shows.** A job with approved egress is given `<bridge>/<lease>/` at `/run/stratum-egress`, read-only. The egress service binds its socket inside that directory but has no write permission on the bridge itself, so it cannot rename, remove or replace the directory to point the mount at another host path (`crates/stratum-runner/src/egress_dir.rs:1`). The runner makes the directory with `mkdirat` and checks the descriptor, not the path (`crates/stratum-runner/src/egress_dir.rs:137`, `crates/stratum-runner/src/egress_dir.rs:148`). Removal unlinks the socket name and the directory only, so anything else inside keeps the directory (`crates/stratum-runner/src/egress_dir.rs:174`).

**Why it is this way.** The service that faces the outside must not be able to choose what a job mounts, so the directory is made by the runner, which is why a create that asks for egress against a runner without a bridge is refused (`crates/stratum-runner/src/service.rs:654`). Access for the service and the job comes from a default ACL on the bridge, so the runner never calls `chmod` on a lease directory, which would reset the ACL mask (`crates/stratum-runner/src/egress_dir.rs:34`). The runner checks only its own view of the bridge: Docker resolves the bind source in the tenant daemon's namespace after those checks, so the bridge's permission layout is a host step and the deploy guide records the gap as a residual (`crates/stratum-runner/src/egress_dir.rs:23`, `deploy/README.md:231`).
