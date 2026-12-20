---
id: OP-02
title: The operator TUI
area: operations
governing: [README.md, docs/guides/guided-setup.md]
adrs: [D08]
sources:
  - crates/stratum-node-cli/src/lib.rs
  - crates/stratum-node-cli/src/tui.rs
  - crates/stratum-node-cli/src/tui_map.rs
  - crates/stratum-node-cli/src/tui/worker.rs
  - crates/stratum-node-cli/src/tui/known_nodes.rs
  - crates/stratum-node-cli/src/tui/hardware.rs
  - crates/stratum-node-cli/src/tui/coding.rs
  - crates/stratum-node-cli/src/tui/catalogue.rs
  - crates/stratum-node-cli/src/tui/host_check.rs
  - crates/stratum-node-cli/src/tui/palette.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratum tui` is a full-screen terminal interface over the administrator's loopback API. It is built behind a default-on `tui` Cargo feature that brings in `ratatui` and `crossterm`, and a library user can leave them out (`crates/stratum-node-cli/src/lib.rs:15`, `crates/stratum-node-cli/src/lib.rs:151`). It has twelve screens: Status, Members, Invitations, Backups, Federation, Workspace, Audit, Upgrade, System, Activity, Coding and Applications (`crates/stratum-node-cli/src/tui.rs:149`, `crates/stratum-node-cli/src/tui.rs:165`). System and Activity are the hardware screens, and `hardware()` is the one test that tells them apart from the rest (`crates/stratum-node-cli/src/tui.rs:180`).

The input loop never waits on the network. It polls for a key every 100 ms, draws, hands any request to a worker thread over a channel, and applies only finished answers (`crates/stratum-node-cli/src/tui.rs:90`, `crates/stratum-node-cli/src/tui.rs:1685`, `crates/stratum-node-cli/src/tui/worker.rs:132`). Quit, Escape and Ctrl-C therefore work while a request hangs. Every string that comes from the node goes through `safe_text` before it reaches a screen (`crates/stratum-node-cli/src/tui.rs:255`).

Trust in the node is a pinned DID. The DID is fixed before the screen opens, from `--expect-node`, from the `known-nodes` record, or from the operator's answer to a question on the ordinary terminal (`crates/stratum-node-cli/src/tui.rs:1769`). The worker then reads the unsigned `/readyz` before every signed request and compares the DID with the pinned one (`crates/stratum-node-cli/src/tui/worker.rs:181`).

The Coding screen is not a view. After confirmation it hands the terminal to another process, and it is described in OP-02.5 with the rest. The commands the screens mirror are in OP-01, the deployment flow that writes the host-side files is OP-04, and the vault is OP-03.

## For the business

The operator TUI is a live dashboard for the person who runs a node. It shows whether the node is healthy, who the members are, which invitations are open, when the last backups ran, what the audit log says, and, if the operator allows it, how hot and how busy the machine is. It can also approve or withdraw an application from the catalogue, after asking.

It is careful about which node it is talking to. The first time it meets a node it shows the node's identity and asks the operator to confirm it, and it remembers the answer. If a different node ever answers at the same address, it stops sending signed requests and says so.

## OP-02.1 Panels and workers

```mermaid
flowchart TB
    subgraph LOOP["Input loop, main thread"]
        EV["poll a key every 100 ms<br/>tui.rs:90"]
        ST["TuiState: one screen, its lines<br/>tui.rs:544"]
        DR["draw<br/>tui.rs:1244"]
        RN["Runner: queue, in flight<br/>tui.rs:1422"]
    end
    subgraph WK["Worker thread"]
        JB["Job: Fetch, Catalogue, Reconnect<br/>worker.rs:65"]
        PIN["read readyz, compare pinned DID<br/>worker.rs:181"]
        RD["the screen's own read<br/>worker.rs:220"]
    end
    subgraph SCR["Screens"]
        S1["signed lists: Members, Invitations,<br/>Backups, Federation, Workspace<br/>worker.rs:241"]
        S2["Audit: checkpoint and tail<br/>worker.rs:267"]
        S3["Status, Upgrade, Coding<br/>from readyz alone<br/>worker.rs:204"]
        S4["System, Activity<br/>telemetry, no node request<br/>worker.rs:198"]
        S5["Applications: catalogue<br/>worker.rs:226"]
    end
    EV --> ST --> DR
    EV --> RN
    RN -->|"send"| JB
    JB --> PIN --> RD
    RD --> S1
    RD --> S2
    RD --> S3
    RD --> S4
    RD --> S5
    RD -->|"Msg::Done"| RN
    RN --> ST
```

**What it shows.** One main thread owns the terminal and the state; one worker thread does all the I/O. The loop queues at most one job in flight and one waiting, and a finished job comes back as a message that the loop applies to the state (`crates/stratum-node-cli/src/tui.rs:1532`, `crates/stratum-node-cli/src/tui.rs:1542`, `crates/stratum-node-cli/src/tui/worker.rs:118`). Each screen has its own read behind the same pin check. Status, Upgrade and Coding reuse the `/readyz` that the pin check already made, and the hardware screens ask the node nothing (`crates/stratum-node-cli/src/tui/worker.rs:198`, `crates/stratum-node-cli/src/tui/worker.rs:204`).

**Why it is this way.** A request over an `ssh` forward can hang, and a terminal that stops answering keys is worse than a slow screen. The refresh runs on a timer only for the screens that follow the node, which are Status, Audit, the hardware screens and any screen while disconnected (`crates/stratum-node-cli/src/tui.rs:1646`). The tick of 100 ms is how often the loop looks for finished work and keys (`crates/stratum-node-cli/src/tui.rs:90`). The minimum terminal size is 80 by 24, and a smaller one is refused before the screen opens (`crates/stratum-node-cli/src/tui.rs:79`, `crates/stratum-node-cli/src/tui.rs:307`).

**Invariant:** a catalogue change is sent only when the host check has not refused, the DID is pinned, the link is up, no error is showing and no job is in flight; otherwise the screen says "Busy or disconnected" and the operator must refresh and review again (`crates/stratum-node-cli/src/tui.rs:1713`, `crates/stratum-node-cli/src/tui.rs:1721`).

**Invariant:** the catalogue selection and the confirmation are tied to an application ID, never to a list position, and a refresh that changes the selected row cancels a pending confirmation (`crates/stratum-node-cli/src/tui/catalogue.rs:1-2`, `crates/stratum-node-cli/src/tui/catalogue.rs:16-23`).

## OP-02.2 Data refresh

```mermaid
sequenceDiagram
    participant LP as input loop
    participant WK as worker
    participant ND as node, loopback
    LP->>WK: Fetch job for the Audit screen
    WK->>ND: readyz, unsigned
    ND-->>WK: node DID
    Note over WK: a different DID ends the job as Mismatch, worker.rs:183
    WK->>ND: audit checkpoint, signed
    WK->>ND: readyz again
    WK->>ND: audit tail, a page of 50
    Note over WK: a long log is read from the last page, worker.rs:287
    ND-->>WK: records and latest sequence
    WK-->>LP: AuditPage with a new cursor
    LP->>LP: keep at most 500 lines (tui.rs:96)
```

**What it shows.** The longest refresh, the Audit screen. The pin check runs first, then the signed checkpoint, then the pin check again before each tail request. The first read of a long log asks for the page that ends at the newest record, and later reads continue from the cursor (`crates/stratum-node-cli/src/tui/worker.rs:267`). The state keeps at most 500 tail lines (`crates/stratum-node-cli/src/tui.rs:96`).

**Why it is this way.** Each signed request is a fresh connection, and a node swapped in between two of them would otherwise receive a signed read. Checking before each one narrows the window to the gap between the check and its request. The code says what the check cannot do: a node swapped inside that gap is not noticed for that request, and a signed read that reached it could be replayed within its validity window, because reads skip the replay table (`crates/stratum-node-cli/src/tui.rs:22`, `crates/stratum-node-cli/src/tui/worker.rs:13`).

**Debt:** the DID check guards against an accidental swap and not against an impostor, since the DID is only what the node says of itself; the code states this in its own comments (`crates/stratum-node-cli/src/tui/worker.rs:16`).

## OP-02.3 Known nodes

```mermaid
stateDiagram-v2
    [*] --> Asked : no expect-node and no record for this key
    [*] --> Pinned : expect-node equals the observed DID
    [*] --> Refused : expect-node differs from the observed DID
    Asked --> Confirmed : operator answers yes
    Asked --> Refused : operator answers no, or no terminal
    [*] --> Recorded : record found for this key
    Recorded --> Pinned : recorded DID equals the observed DID
    Recorded --> Refused : recorded DID differs
    Confirmed --> Pinned : entry appended under the lock
    Pinned --> Mismatched : a later readyz reports another DID
    Mismatched --> [*] : no further signed request
```

**What it shows.** How the pin is established and what ends it. The three sources are `--expect-node`, an entry from an earlier run, and the operator's yes on a first connection, in that order of preference (`crates/stratum-node-cli/src/tui.rs:1769`). The record is one `<key> <DID>` pair per line, where the key is the ssh destination or, for a node reached without ssh, its URL (`crates/stratum-node-cli/src/tui/known_nodes.rs:1`).

**Why it is this way.** A silent re-pin would defeat the check, so an entry that exists is never overwritten and a different DID is a refusal (`crates/stratum-node-cli/src/tui/known_nodes.rs:184`). The directory must be a real directory owned by the operator and not writable by group or other, and the file must be mode `0600`, so another user cannot delete or swap the record (`crates/stratum-node-cli/src/tui/known_nodes.rs:50`, `crates/stratum-node-cli/src/tui/known_nodes.rs:84`). A second TUI started at the same moment is handled by an exclusive lock, and the answer is re-read under the lock before the append (`crates/stratum-node-cli/src/tui/known_nodes.rs:145`, `crates/stratum-node-cli/src/tui/known_nodes.rs:166`). The write is a temporary file, a sync, a rename and a directory sync (`crates/stratum-node-cli/src/tui/known_nodes.rs:254`).

**Invariant:** with no terminal on standard input and no `--expect-node`, the first connection is refused and nothing is recorded (`crates/stratum-node-cli/src/tui.rs:1795`).

**Tension:** the refusal text calls the check a label check and says the ssh host key is the trust anchor (`crates/stratum-node-cli/src/tui/known_nodes.rs:139`), while a node reached without ssh has no host key behind the record, only the URL as its key (`crates/stratum-node-cli/src/tui/known_nodes.rs:3`).

## OP-02.4 Host check

```mermaid
flowchart TB
    CON["connect with ssh"]
    SET["read settled.json from the host<br/>host_check.rs:53"]
    NAME["must name the pinned node<br/>host_check.rs:63"]
    ACC["node account must be present<br/>host_check.rs:69"]
    RUN["ask the host who owns the admin port<br/>host_check.rs:94"]
    OK["screen opens"]
    REC["reconnect from the screen<br/>worker.rs:313"]
    BATCH["same check, BatchMode, no questions<br/>host_check.rs:85"]
    REF["HostRefused: no signed request<br/>worker.rs:113"]
    CON --> SET --> NAME --> ACC --> RUN --> OK
    OK --> REC --> BATCH
    BATCH -->|"exit 0 and the exact reply"| OK
    BATCH -->|"anything else"| REF
    SET -->|"missing file or older host"| REF
```

**What it shows.** The host-side check that `--ssh` adds. Before the screen opens, the TUI reads `settled.json` that the deployment flow wrote on the host, checks that it names the pinned node, takes the node account from it, and asks the host whether that account alone owns the loopback admin port and the node there reports the pinned DID (`crates/stratum-node-cli/src/tui/host_check.rs:45`). The check runs again on every reconnect, with ssh forbidden to ask anything, and every outcome but exit status 0 with the exact expected reply is a refusal (`crates/stratum-node-cli/src/tui/host_check.rs:85`, `crates/stratum-node-cli/src/tui/worker.rs:313`).

**Why it is this way.** The DID check says which node answered; the host check says which account on the host owns the port it answered on. It is not repeated before each request, because between checks only the DID read covers a swap (`crates/stratum-node-cli/src/tui/host_check.rs:1`). While the check has refused, the loop drops queued refreshes and sends nothing signed (`crates/stratum-node-cli/src/tui.rs:1477`).

**Open:** the check needs `settled.json`, which a host from before the check does not write, and the TUI then refuses with a message to let the host flow finish (`crates/stratum-node-cli/src/tui/host_check.rs:53`). Nothing in the sources says how an operator on an older host is meant to use `--ssh` with the TUI in the meantime.

## OP-02.5 Federated hardware view and the Coding hand-off

```mermaid
flowchart TB
    SRC["Source: local, or over ssh<br/>hardware.rs:24"]
    RD["read the telemetry feed<br/>hardware.rs:43"]
    DEC["decode: up to 16 hosts<br/>hardware.rs:190"]
    NAME["host names: 16 chars at most,<br/>letters, digits, dash, underscore, dot<br/>hardware.rs:211"]
    BAT["Batch: hosts, skipped count, error<br/>hardware.rs:175"]
    PAN["Panels.update: keep samples, pick newest host<br/>hardware.rs:284"]
    VIEW["System and Activity<br/>tui.rs:180"]
    COD["Coding menu: four local tools, or a member workspace<br/>coding.rs:19"]
    CONF["confirm, then leave the interface<br/>tui.rs:1733"]
    CMD["child process, own foreground group<br/>coding.rs:165"]
    SRC --> RD --> DEC --> NAME --> BAT --> PAN --> VIEW
    VIEW -.-> COD
    COD --> CONF --> CMD
```

**What it shows.** The hardware screens read a host's telemetry feed on demand, either on the local machine or over ssh, and decode up to 16 hosts from one read. Only numeric sensors and validated host names enter a panel, and no process, user, tool or prompt data is shown (`crates/stratum-node-cli/src/tui/hardware.rs:1`, `crates/stratum-node-cli/src/tui/hardware.rs:190`). A host that cannot be decoded is counted as skipped, and a read with no usable host shows an error line instead of an empty panel (`crates/stratum-node-cli/src/tui/hardware.rs:175`). The update keeps a window of 48 samples per host, and a host that stops reporting for longer than 360 seconds is shown as stale (`crates/stratum-node-cli/src/tui/hardware.rs:18`, `crates/stratum-node-cli/src/tui/hardware.rs:21`, `crates/stratum-node-cli/src/tui/hardware.rs:374`). The hardware screens refresh only while the terminal has focus and the help is closed (`crates/stratum-node-cli/src/tui.rs:1485`).

The Coding screen lists four local tools and, if a member origin and key were given, a member workspace (`crates/stratum-node-cli/src/tui/coding.rs:19`). After confirmation the loop returns, the interface is torn down, and the tool runs in its own foreground group, so Ctrl-C reaches the tool and does not kill the client (`crates/stratum-node-cli/src/tui.rs:1733`, `crates/stratum-node-cli/src/tui.rs:2111`, `crates/stratum-node-cli/src/tui/coding.rs:165`).

**Why it is this way.** The operator's ssh session never receives keystrokes: the hand-off is to a local executable or to a separately authenticated member session, and the child is started with the client's own environment variables for key, origin, connect address, URL and CA file removed (`crates/stratum-node-cli/src/tui/coding.rs:1`, `crates/stratum-node-cli/src/tui/coding.rs:128`). The member workspace needs an HTTPS origin and a key that is not the operator's, which is checked by file alias and by public identity (`crates/stratum-node-cli/src/tui.rs:1830`, `crates/stratum-node-cli/src/tui.rs:1837`, `crates/stratum-node-cli/src/tui/coding.rs:146`). The colours all come from one palette, stored as true colour and reduced to what the terminal can show (`crates/stratum-node-cli/src/tui/palette.rs:1`, `crates/stratum-node-cli/src/tui/palette.rs:68`).

**Invariant:** the Coding hand-off to a member workspace is the client's own `attach` command run with the member's key, so the member's credentials never pass through the operator's session (`crates/stratum-node-cli/src/tui/coding.rs:114`).

**Debt:** `tui_map.rs` is compiled only for tests, and it keeps the TUI and the commands from showing different words by reading the crate's source text, not by running either (`crates/stratum-node-cli/src/lib.rs:180-181`, `crates/stratum-node-cli/src/tui_map.rs:16-18`). Its own header says that it proves a command has not gone back to building its own text, and that it does not prove a call is reached.
