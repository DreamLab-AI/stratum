---
id: FD-04
title: Federated telemetry
area: federation
governing: [docs/design/agent-runtime.md]
adrs: [D07]
sources:
  - crates/stratum-telemetry/src/main.rs
  - crates/stratum-telemetry/src/activity.rs
  - crates/stratum-telemetry/src/bridge.rs
  - crates/stratum-telemetry/src/demand.rs
  - crates/stratum-telemetry/src/files.rs
  - crates/stratum-telemetry/src/node.rs
  - crates/stratum-telemetry/src/probe.rs
  - crates/stratum-telemetry/src/wire.rs
  - deploy/host/stratum-telemetry.service
  - deploy/examples/telemetry.example.env
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-telemetry` is a long-lived host service that shares hardware telemetry between federated hosts only while someone is looking at it. A viewer on screen reads a frame file in a directory that workspaces mount read-only. The daemon notices that read, asks each peer for frames with a small "want" message, and the peers send frames while a recent want stands. It reaches peers through the local `stratum` command-line client, so signing and sending stay in the one client that already does them (`crates/stratum-telemetry/src/node.rs:94`).

It is not part of the node's controller: it queues messages in the node's federation outbox and reads the node's message list (FD-02, held), and it holds no key itself. The operator key file path is a parameter, not a value this topic reads (`deploy/examples/telemetry.example.env:6`). The probe process (`systemscape --probe`) is a separate program and is only supervised here.

Not covered: the viewer program, the activity counts exporter beyond its fixed bounds, and the node's federation outbox and inbox.

## For the business

Nodes can show each other's machine health, such as load, memory and graphics card use, but only while a person is watching the screen. Nobody watching means nothing leaves the machine except one check a minute of the node's own message list. This keeps the traffic and the audit trail from growing with time and keeps a quiet partnership quiet.

A viewer that arrives late can still see the last two hours, because each host records its own history locally all the time and sends the missing part when asked. Only fixed numbers leave a host. No logs, names or file contents do.

## FD-04.1 Demand signal

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Watching: viewer opens a frame file
    Watching --> Watching: another open within 60 s
    Watching --> Idle: no open for 60 s
    Idle --> Serving: a peer want arrives, valid 330 s
    Watching --> Serving: a peer want arrives as well
    Serving --> Idle: want older than 330 s
    Serving --> Serving: next want within 330 s
```

**What it shows.** Two independent conditions, not one state. A host is watching when a viewer opened a frame file in the last 60 seconds, and serving when a peer's newest want arrived in the last 330 seconds. Watching makes the host send wants every 120 seconds and write its own frame for local viewers. Serving makes it send frames to the peer every 150 seconds (`crates/stratum-telemetry/src/bridge.rs:27`, `crates/stratum-telemetry/src/bridge.rs:29`, `crates/stratum-telemetry/src/bridge.rs:32`, `crates/stratum-telemetry/src/bridge.rs:39`).

**Why it is this way.** A want lives for two repeats and a little, so one lost want does not interrupt the frames (`crates/stratum-telemetry/src/bridge.rs:32`). The log lines on the transitions are the observable edges (`crates/stratum-telemetry/src/bridge.rs:175`, `crates/stratum-telemetry/src/bridge.rs:180`).

**Invariant:** the demand signal is an inotify open event on a frame file only, so the daemon's own writes, which go to a temporary and are renamed, and reads of history files are never demand (`crates/stratum-telemetry/src/demand.rs:28`, `crates/stratum-telemetry/src/demand.rs:64`).

## FD-04.2 Want and frames

```mermaid
sequenceDiagram
    autonumber
    participant VW as viewer on host A
    participant A as host A daemon<br/>crates/stratum-telemetry/src/bridge.rs:166
    participant NA as node A outbox and list
    participant NB as node B outbox and list
    participant B as host B daemon<br/>crates/stratum-telemetry/src/bridge.rs:301
    VW->>A: open frame file, inotify event (demand.rs:39)
    A->>A: watching, send a want to each peer every 120 s (bridge.rs:287)
    A->>NA: federation send, content WANT with since slot (node.rs:94)
    NA->>NB: federation delivery, FD-02
    B->>NB: read the message list every 20 s when active, 60 s when idle (bridge.rs:202)
    NB-->>B: inbox entries, newest first
    B->>B: match sender to a configured peer, parse the prefix (bridge.rs:315)
    B->>B: new want, send recorded slots after since, at most 2 h (bridge.rs:387)
    B->>NB: HISTORY messages (bridge.rs:376)
    loop while the want is under 330 s old
        B->>NB: FRAME every 150 s if the probe frame is under 30 s old (bridge.rs:432)
    end
    A->>NA: read list, write peer frame with its own time, merge history rows (bridge.rs:353)
    VW->>A: next read shows the peer's frame
```

**What it shows.** The only coupling between hosts is three kinds of message content, tagged `STRATUM_TELEMETRY:`, `STRATUM_TELEMETRY_WANT:` and `STRATUM_TELEMETRY_HISTORY:` (`crates/stratum-telemetry/src/wire.rs:24`, `crates/stratum-telemetry/src/wire.rs:26`, `crates/stratum-telemetry/src/wire.rs:28`). Each body carries a version, and a body of another version is ignored (`crates/stratum-telemetry/src/wire.rs:57`). A want carries the newest slot already held, so only missing slots are sent (`crates/stratum-telemetry/src/bridge.rs:279`). A history is capped at two hours (`crates/stratum-telemetry/src/bridge.rs:43`).

**Why it is this way.** Federation messages are persistent, hash-chained rows on both nodes, so frames at 150-second intervals add fewer than 600 messages a day to a peer's inbox (comment at `crates/stratum-telemetry/src/bridge.rs:37`). A frame that would not fit in one message is not sent (`crates/stratum-telemetry/src/wire.rs:105`).

**Invariant:** messages from a sender that is not a configured peer are ignored, and files are named after the configured peer for the verified sender, never after the content (`crates/stratum-telemetry/src/bridge.rs:315`).

## FD-04.3 Local probe

```mermaid
flowchart TB
    L["main loop, once a second<br/>crates/stratum-telemetry/src/main.rs:219"] --> N{"bridge.needs_probe<br/>crates/stratum-telemetry/src/bridge.rs:158"}
    N -->|"recording on, no local frame yet, watching, or serving"| E["probe.ensure_running<br/>crates/stratum-telemetry/src/probe.rs:68"]
    N -->|"none of these"| S["probe.stop<br/>crates/stratum-telemetry/src/probe.rs:127"]
    E --> C["spawn systemscape --probe, 5 s sensors, 15 s GPU<br/>crates/stratum-telemetry/src/probe.rs:98"]
    C --> R{"recording on?<br/>crates/stratum-telemetry/src/probe.rs:56"}
    R -->|yes| REC["--record writes 150 s slots to the state directory"]
    R -->|no| NOREC["probe runs only while frames are needed"]
    C --> V{"stdout line is a version 1 object?<br/>crates/stratum-telemetry/src/probe.rs:106"}
    V -->|yes| LT["held as the latest frame with its time"]
    X["probe exits"] --> BO["restart with doubling backoff, at most 60 s<br/>crates/stratum-telemetry/src/probe.rs:14"]
```

**What it shows.** The daemon supervises one probe child. With recording on, which is the default, the probe never stops, so a viewer can catch up on what happened while nobody watched. With `--no-record` the probe runs only while a viewer is watching or a peer wants frames. A frame is accepted only if it is a version-1 JSON object, and a stalled probe, one whose frame is over 30 seconds old, sends nothing (`crates/stratum-telemetry/src/bridge.rs:432`).

**Why it is this way.** Recording writes to the local disk only, so it costs no federation traffic (`crates/stratum-telemetry/src/main.rs:14`). A node that does not want to record takes catch-up away rather than keeping a probe running.

**Invariant:** a probe that exits is restarted only after a backoff that doubles from 5 seconds to at most 60, so a crashing probe cannot spin the daemon (`crates/stratum-telemetry/src/probe.rs:14`, `crates/stratum-telemetry/src/probe.rs:68`).

## FD-04.4 Files read by the viewer

```mermaid
flowchart TB
    D["telemetry directory, mode 0755<br/>crates/stratum-telemetry/src/main.rs:154"]
    D --> J["name.json: latest frame, file time is the frame's time<br/>crates/stratum-telemetry/src/bridge.rs:235"]
    D --> H["name.history.jsonl: recorded slots, merged by slot time<br/>crates/stratum-telemetry/src/files.rs:87"]
    D --> A[".activity: empty marker opened by an activity viewer<br/>crates/stratum-telemetry/src/main.rs:159"]
    W["every write: temporary file then rename<br/>crates/stratum-telemetry/src/files.rs:53"] --> D
    ST["state directory, mode 0700, probe recording<br/>crates/stratum-telemetry/src/main.rs:157"]
    RD["read_rows reads at most 4 MiB from the end<br/>crates/stratum-telemetry/src/files.rs:25"] --> H
    O["activity counts: loopback scrape only, at most 64 KiB<br/>crates/stratum-telemetry/src/activity.rs:56"] --> J
```

**What it shows.** The viewer sees a directory the daemon fills. A frame file's modification time is the time the frame was taken, so an old frame reads as old. History is a line-per-slot file that is merged by slot time, so receiving the same slot twice changes nothing. The activity marker file lets an activity viewer signal that it wants counts, which are only attached to a frame that is already due (`crates/stratum-telemetry/src/activity.rs:19`).

**Why it is this way.** Writing by rename means a reader never sees half a file and the daemon never opens a target file itself, so any open of a target is a viewer (`crates/stratum-telemetry/src/files.rs:53`). The probe's own recording stays in a private directory because only the directory of frames is mounted into workspaces.

**Drift:** the file header says the daemon never opens a target file itself, while `held_since` and `absorb` read the peer history files in the same directory (`crates/stratum-telemetry/src/bridge.rs:279`, `crates/stratum-telemetry/src/files.rs:58`). They are not frame files, so demand ignores them (`crates/stratum-telemetry/src/demand.rs:64`).

## FD-04.5 No traffic when idle

```mermaid
flowchart TB
    S["daemon starts<br/>crates/stratum-telemetry/src/main.rs:160"] --> F["one local frame written so the directory is not empty<br/>crates/stratum-telemetry/src/bridge.rs:188"]
    F --> I{"watching or serving?<br/>crates/stratum-telemetry/src/bridge.rs:202"}
    I -->|no| P["read the local message list once a minute<br/>crates/stratum-telemetry/src/bridge.rs:212"]
    P --> NW{"new peer want?<br/>crates/stratum-telemetry/src/bridge.rs:341"}
    NW -->|no| I
    NW -->|yes| SV["serving: history, then frames while the want stands"]
    I -->|yes| ACT["list every 20 s, wants every 120 s, frames every 150 s"]
    ACT --> I
    OUT["nothing is sent to a peer when neither holds<br/>crates/stratum-telemetry/src/bridge.rs:411"]
    I -->|no| OUT
```

**What it shows.** With nobody watching on either side, the only recurring work is a local command that lists the node's messages once a minute, which is also how a peer's want is noticed, so a want can wait up to a minute before it is seen (`crates/stratum-telemetry/src/bridge.rs:34`). One frame is written at start so a fresh directory has a file for a viewer to open: a view with no file to read never signals that it is watching (`crates/stratum-telemetry/src/bridge.rs:188`).

**Why it is this way.** Both sides hold the federation message list as a record, so telemetry that nobody reads would add rows to the audit and delivery paths for nothing. The unit restarts the daemon on failure and keeps its state and telemetry directories under the service manager's control (`deploy/host/stratum-telemetry.service:17`, `deploy/host/stratum-telemetry.service:21`).

**Open:** the want's `since` field is the newest slot the asker holds, and nothing in these sources bounds how many history messages one want can produce beyond the two-hour backfill and the one-message size cap (`crates/stratum-telemetry/src/bridge.rs:387`, `crates/stratum-telemetry/src/wire.rs:127`).
