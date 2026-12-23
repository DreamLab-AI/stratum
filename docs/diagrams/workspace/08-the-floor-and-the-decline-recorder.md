---
id: WS-08
title: The floor and the decline recorder
area: workspace
governing:
  - docs/expectations/step-4b-profile.md
  - docs/design/ADR.md
adrs: [D13]
sources:
  - crates/stratum-floor/src/main.rs
  - crates/stratum-floor/src/detect.rs
  - crates/stratum-floor/src/record.rs
  - crates/stratum-floor/src/show.rs
  - crates/stratum-floor/src/spool.rs
  - crates/stratum-floor/src/store.rs
  - deploy/tenant-compose.floor.yml
  - deploy/examples/floor.example.md
  - deploy/workhorse/profile.toml
  - docs/expectations/step-4b-profile.md
  - docs/design/ADR.md
  - crates/stratum-runner/src/profile.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The floor is the first instruction tier: a short text, written by the node's administrator, that every agent in every workspace carries however it was started. The example floor tells an agent to stop at a safe point when a task conflicts with its values, to begin its report with `DECLINED:`, and to pass a delegate's decline up unchanged (`deploy/examples/floor.example.md:5`). The runner mounts the file read-only into the container, so the member cannot change it (`docs/expectations/step-4b-profile.md:66`).

The decline recorder is what makes the floor's other promise true: that a report beginning `DECLINED:`, or a follow-up beginning `FLOOR:`, is recorded verbatim and shown to the member at their next turn (`crates/stratum-floor/src/main.rs:3`). It is a Claude Code hook with three events. A record is written to a private spool first, then to the member's memory store, and a later prompt tells the member what is unread.

This topic does not cover the runner's mount and its start-up checks on the floor file (held for a later pass), or the memory server's side of the store call (WS-06).

**Debt:** the recorder runs in Claude Code and Codex only. Antigravity's payloads are not ones it reads and OpenCode has no hook file, so a decline there is not recorded, although the floor tells every agent it will be (`deploy/workhorse/profile.toml:151`, `docs/design/ADR.md:80`).

**Drift (example floor vs recorder):** the recorder treats `FLOOR:` as a second marker (`crates/stratum-floor/src/detect.rs:70`), while the example floor text never mentions it and says only that where declines are recorded is set by the operator (`deploy/examples/floor.example.md:11`).

## For the business

The floor is a short statement every assistant in the organisation operates under. One part of it gives an assistant a way to say no: if it is asked to do something that conflicts with its values, it can stop and say so, and that is not treated as a fault.

When an assistant does decline, its exact words are kept, not summarised. The member sees a one-line notice the next time they type, and can read the full text on request. If the memory service is down, the words are kept on disk and stored later, and the member is told they are not yet stored.

At present this works only for one of the four assistants a member can use. For the others, the floor still asks the assistant to decline in this way but nothing captures it.

## WS-08.1 From hook to record

```mermaid
sequenceDiagram
    autonumber
    participant HK as Claude Code hook
    participant MN as hook_stop<br/>crates/stratum-floor/src/main.rs
    participant DT as detect<br/>crates/stratum-floor/src/detect.rs
    participant SP as Spool<br/>crates/stratum-floor/src/spool.rs
    participant ST as Session<br/>crates/stratum-floor/src/store.rs
    HK->>MN: Stop or SubagentStop with a JSON payload (crates/stratum-floor/src/main.rs:252)
    MN->>DT: final_message then marker_of (crates/stratum-floor/src/detect.rs:114)
    alt no marker
        MN->>SP: retry unstored records unless the store failed within a minute (crates/stratum-floor/src/main.rs:74)
    else a marker
        MN->>SP: keep the record, written and synced first (crates/stratum-floor/src/spool.rs:146)
        MN->>ST: flush, the new record first (crates/stratum-floor/src/main.rs:339)
        ST->>ST: memory_store then memory_retrieve, the values must match (crates/stratum-floor/src/store.rs:109)
        ST-->>MN: stored, or a failure with its reason
        MN->>SP: mark stored (crates/stratum-floor/src/spool.rs:182)
    end
    MN-->>HK: exit 0 always (crates/stratum-floor/src/main.rs:164)
    Note over MN: INVARIANT: a hook never blocks, exit status 2 would block the turn,<br/>crates/stratum-floor/src/main.rs:164
```

**What it shows.** The final message is read from the hook payload, or from the end of the transcript when the payload has none. If it begins with a marker, the record goes to disk before anything else, and the store is then tried with a bounded wait.

**Why it is this way.** The harness reads exit status 2 as "block this turn", so every failure, bad arguments included, ends in exit 0 and is written to standard error and the spool log without the words (`crates/stratum-floor/src/main.rs:164`, `crates/stratum-floor/src/main.rs:218`). A failed spool does not lose the record when the store works, and the error says so (`crates/stratum-floor/src/main.rs:290`).

**Invariant:** the spool is written and synced before the store is tried, so a record is never held only in memory (`crates/stratum-floor/src/spool.rs:146`).

## WS-08.2 Spool and store

```mermaid
flowchart TB
    REC["Record: key, marker, time, event, session, agent, directory, words<br/>crates/stratum-floor/src/record.rs:30"]
    CAP["words kept byte for byte up to 262144 bytes, a cut is flagged<br/>crates/stratum-floor/src/record.rs:16"]
    KEY["key fixed when the record is made, so a retry writes the same key<br/>crates/stratum-floor/src/record.rs:30"]
    SPD["spool directory mode 0700, files 0600, temp name then rename<br/>crates/stratum-floor/src/spool.rs:146"]
    JSON["stem.json, written once and never changed<br/>crates/stratum-floor/src/spool.rs:3"]
    STO["stem.stored, empty, made when the store confirms<br/>crates/stratum-floor/src/spool.rs:49"]
    RDM["stem.read, empty, made when the member was shown it<br/>crates/stratum-floor/src/spool.rs:49"]
    RM["files removed only when both marks exist<br/>crates/stratum-floor/src/spool.rs:182"]
    NSP["store: the member's own memory socket, namespace floor-records<br/>crates/stratum-floor/src/record.rs:19"]
    UNR["store unreachable marker, one minute back-off<br/>crates/stratum-floor/src/spool.rs:279"]
    REC --> CAP
    REC --> KEY
    REC --> SPD
    SPD --> JSON
    JSON --> STO
    JSON --> RDM
    STO --> RM
    RDM --> RM
    JSON --> NSP
    NSP --> UNR
```

**What it shows.** A record is three facts, each a file. A change of state only creates a file, so two hooks that finish at once never read, change and write back the same one.

**Why it is this way.** Nothing is written anywhere else: not to the node's shared memory, not to the hub, not to a log outside the spool (`crates/stratum-floor/src/main.rs:31`). A store is believed only on positive evidence: `success: true` and then a read-back of the same value (`crates/stratum-floor/src/store.rs:9`).

**Invariant:** a record's files are removed when both marks exist and at no other time (`crates/stratum-floor/src/spool.rs:182`).

**Invariant:** a repeated record (same stem) is not written again; its read mark is cleared so it is shown again, by design, "since the same words were said again" (`crates/stratum-floor/src/spool.rs:140`, `crates/stratum-floor/src/spool.rs:150`).

## WS-08.3 Shown at the next turn

```mermaid
stateDiagram-v2
    [*] --> Kept: record written to the spool
    Kept --> Stored: store confirms after read-back
    Kept --> Kept: store fails, retried on later Stop, list or flush
    Kept --> Shown: member's next prompt names it
    Stored --> Shown: member's next prompt names it
    Shown --> Read: list on a terminal or with clear
    Shown --> Shown: list with keep or piped output
    Read --> Gone: stored and read, files removed
    Stored --> Gone: read and stored, files removed
```

**What it shows.** A record is unread until `list` marks it. The next prompt line counts unread records by kind, quotes the start of the oldest and says how many are not yet in the store. `list` marks records read only when its output is a terminal or `--clear` is given.

**Why it is this way.** The prompt hook never calls the store, so a store that hangs cannot delay a prompt (`crates/stratum-floor/src/main.rs:310`). Prompts the member did not type, those with an agent id or a harness-written opening tag, get no line (`crates/stratum-floor/src/detect.rs:170`).

**Invariant:** the one-line notice is built from the spool alone (`crates/stratum-floor/src/show.rs:34`).

**Debt:** the notice is delivered as both a message to the member and context to the agent, so the agent can answer a question about it, which makes a record's text part of what the agent sees (`crates/stratum-floor/src/main.rs:321`).

## WS-08.4 Detection rules

```mermaid
flowchart TB
    PAY["hook payload"]
    DIR["last_assistant_message, when not blank<br/>crates/stratum-floor/src/detect.rs:114"]
    TRN["else the last assistant text in the transcript tail, 16 MiB<br/>crates/stratum-floor/src/detect.rs:132"]
    MK["marker_of: skip whitespace and markdown, ASCII case ignored<br/>crates/stratum-floor/src/detect.rs:99"]
    FIRST["the marker must come first, a mention later is not a record<br/>crates/stratum-floor/src/detect.rs:96"]
    TWO["DECLINED or FLOOR<br/>crates/stratum-floor/src/detect.rs:70"]
    MACH["is_machine_turn: harness-written tags are not the member's prompt<br/>crates/stratum-floor/src/detect.rs:170"]
    PAY --> DIR
    PAY --> TRN
    DIR --> MK
    TRN --> MK
    MK --> FIRST
    MK --> TWO
    PAY --> MACH
```

**What it shows.** Detection is textual and local: take the agent's final message, skip leading markdown, and check the first word. Subagent transcripts are read first when a payload names one.

**Why it is this way.** An agent may wrap its first word in `**`, `#` or `>`, so those are skipped, but a message that only mentions a decline further on is not a record (`crates/stratum-floor/src/detect.rs:93`). A transcript whose final assistant line is longer than the tail window is read as having none, since the payload normally carries the message itself (`crates/stratum-floor/src/detect.rs:12`).

**Open:** the four machine-turn tags are the ones seen from one harness, and a harness that writes a different opening tag for its own turns would be treated as the member typing (`crates/stratum-floor/src/detect.rs:20`).

## WS-08.5 How the floor reaches the container

```mermaid
flowchart TB
    FILE["floor file on the host, root-owned, mode 0644<br/>deploy/tenant-compose.floor.yml:20"]
    MNT["compose override mounts it read-only into the runner<br/>deploy/tenant-compose.floor.yml:27"]
    CHK["runner examines it before naming the host path to the tenant daemon<br/>deploy/tenant-compose.floor.yml:9"]
    F1["workspace containers get it read-only at two paths, job containers get none<br/>docs/expectations/step-4b-profile.md:66"]
    F2["refused when missing, empty, over 64 KiB, not a regular file or group writable<br/>docs/expectations/step-4b-profile.md:67"]
    F3["the harness loads it in a session and a subagent<br/>docs/expectations/step-4b-profile.md:68"]
    FILE --> MNT
    MNT --> CHK
    CHK --> F1
    CHK --> F2
    F1 --> F3
```

**What it shows.** The floor is a host file the runner checks and then mounts read-only into each workspace container. The checks hold through the compose mount, except the symlink refusal, which does not.

**Why it is this way.** Through a bind mount the runner sees a symlink's target, so its symlink refusal does not hold, and the file must be kept root-owned and mode 0644 (`deploy/tenant-compose.floor.yml:19`). D15 puts the floor in tier 1, applied by the runner when it creates the container, so members cannot alter it (`docs/design/ADR.md:80`).

**Invariant:** a job container never gets the floor file (`crates/stratum-runner/src/profile.rs:640`, `deploy/tenant-compose.floor.yml:12`).

**Open:** the floor is mounted for Claude Code at its managed-policy path and for every harness at a neutral path, but no harness has been checked loading it in a session or a subagent; F3's host evidence covers mount and immutability only (`docs/expectations/step-4b-profile.md:68`).
