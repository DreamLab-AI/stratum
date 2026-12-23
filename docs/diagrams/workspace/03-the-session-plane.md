---
id: WS-03
title: The session plane
area: workspace
governing:
  - docs/expectations/step-4b-sessions.md
  - docs/design/agent-runtime.md
  - docs/design/ADR.md
adrs: [D09, D30]
sources:
  - deploy/workspace/stratum-animate
  - crates/stratum-animate/src/main.rs
  - crates/stratum-animate/src/telemetry.rs
  - crates/stratum-animation/src/lib.rs
  - crates/stratum-animation/src/voice.rs
  - crates/stratum-animation/src/canvas.rs
  - crates/stratum-sessions/src/main.rs
  - crates/stratum-sessions/src/declare.rs
  - crates/stratum-sessions/src/plan.rs
  - crates/stratum-sessions/src/tmux.rs
  - crates/stratum-sessions/src/pick.rs
  - crates/stratum-node-core/src/sessions.rs
  - deploy/workspace/sessions.toml
  - deploy/workspace/tmux.conf
  - deploy/workspace/stratum-workspace-attach.sh
  - deploy/workspace/stratum-fleet
  - deploy/workspace/check-fleet.sh
  - deploy/workspace/check-binaries-load.sh
  - docs/design/agent-runtime.md
  - docs/design/ADR.md
  - docs/expectations/step-4b-sessions.md
  - docs/design/window-views.md
  - crates/stratum-runner/src/workspaces/windows.rs
  - crates/stratum-runner/src/workspaces.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The session plane is how a member's tabs exist. `stratum-sessions` reconciles one private tmux server to a declaration: the node ships a default, the member may keep a file that reorders, disables and adds tabs, and `apply` creates what is missing (`crates/stratum-sessions/src/main.rs:1`). It has no step that ends anything: `plan` has none and `tmux` has no call that does (`crates/stratum-sessions/src/main.rs:23`). What it will not fix it reports as drift.

The launch script is the caller. On `stratum attach` it exports the environment, runs `apply` when no tmux session exists yet, pushes the environment into the server and then execs `tmux attach-session` (`deploy/workspace/stratum-workspace-attach.sh:362`, `deploy/workspace/stratum-workspace-attach.sh:446`). The controller side of attach is WS-01.4. The transport and the single-use ticket are not repeated here.

Since D30 (proposed 20 December 2026 and built on main after alpha.30, `docs/design/window-views.md:3`), an attached stream may also carry opt-in window controls. The runner lists the member's windows only through a separate, fixed `list-windows` invocation and switches a private tmux view, never interpreting terminal output or writing a control into the terminal (`crates/stratum-runner/src/workspaces/windows.rs:1-3`); its replies travel in their own frame tag beside the terminal bytes (`crates/stratum-runner/src/workspaces.rs:963`). The tabs themselves are unchanged.

This topic does not cover the host-side fleet picker beyond naming it, or what each default tab runs.

**Drift (D09 text vs code):** D09 describes a sessions picker with "busy/idle status" and worktree switching (`docs/design/agent-runtime.md:33`), while `pick` prints a numbered list of windows with slug, name and running command, and selects one (`crates/stratum-sessions/src/pick.rs:43`, `crates/stratum-sessions/src/pick.rs:67`). Whether the list is the end state or a stand-in is not recorded.

**Drift (D09 text vs code):** the design names ownership markers `@stratum-owned`, `@stratum-slug`, `@stratum-did`, `@stratum-lease-gen` and `@stratum-tool` (`docs/design/agent-runtime.md:38`), while the driver sets owned, slug, a fingerprint and a seeded marker only (`crates/stratum-sessions/src/tmux.rs:39`, `crates/stratum-sessions/src/tmux.rs:43`, `crates/stratum-sessions/src/tmux.rs:45`).

## For the business

Each member has their own set of terminal tabs, eight by default: four for watching the system and four for work. Reconnecting does not disturb what is running. A tab that is already busy is never restarted just because the settings changed.

Members may reorder, hide or add tabs through a small file of their own. They cannot change what one of the standard tabs runs, which keeps the standard set predictable. If a member's file is faulty, they still get the standard tabs and are told what was wrong.

Tabs belong to the member's workspace alone. Nobody else's tabs, scrollback or paste buffer share a server with theirs.

## WS-03.1 Declaration merge

```mermaid
flowchart TB
    ND["node default sessions.toml<br/>also built into the binary<br/>crates/stratum-sessions/src/declare.rs:30"]
    MB["member file under the auth directory<br/>at most 64 KiB<br/>crates/stratum-sessions/src/declare.rs:34"]
    RS["resolve parses both<br/>crates/stratum-sessions/src/declare.rs:191"]
    OK{"member file valid?"}
    MG["merge<br/>crates/stratum-sessions/src/declare.rs:260"]
    NODE["node tab: member may set only order and enabled<br/>crates/stratum-sessions/src/declare.rs:331"]
    ADD["new slug: member tab, ordered after the node's last<br/>crates/stratum-sessions/src/declare.rs:279"]
    LIM["at most 32 enabled tabs and at least one<br/>crates/stratum-sessions/src/declare.rs:302"]
    ALONE["node default alone, member_error recorded<br/>crates/stratum-sessions/src/declare.rs:210"]
    CHK["check fails on the member error, apply carries on<br/>crates/stratum-sessions/src/main.rs:319"]
    ND --> RS
    MB --> RS
    RS --> OK
    OK -- yes --> MG
    OK -- no --> ALONE
    MG --> NODE
    MG --> ADD
    MG --> LIM
    ALONE --> CHK
```

**What it shows.** The node's declaration is always read first and must be valid. The member's file is merged over it and any failure drops back to the node's default alone, with the reason carried forward.

**Why it is this way.** A faulty member file must not cost the member their workspace, so `apply` uses the default and reports, while `check` fails so the error is seen (`crates/stratum-sessions/src/main.rs:27`). What a node tab runs is the node's to say, so a member's entry for it takes only `order` and `enabled`.

**Invariant:** a member cannot change the command of a node tab, because `adjust` refuses any other key on it (`crates/stratum-sessions/src/declare.rs:331`).

## WS-03.2 Reconcile plan

```mermaid
sequenceDiagram
    autonumber
    participant SC as attach script
    participant AP as apply<br/>crates/stratum-sessions/src/main.rs
    participant PL as steps<br/>crates/stratum-sessions/src/plan.rs
    participant TM as Tmux driver<br/>crates/stratum-sessions/src/tmux.rs
    SC->>AP: apply with socket and session (deploy/workspace/stratum-workspace-attach.sh:376)
    AP->>AP: lock beside the socket, one apply at a time (crates/stratum-sessions/src/main.rs:489)
    AP->>TM: observe the session (crates/stratum-sessions/src/main.rs:499)
    TM-->>AP: windows, panes, slug and seeded markers (crates/stratum-sessions/src/tmux.rs:209)
    AP->>PL: steps for declaration and observation (crates/stratum-sessions/src/plan.rs:155)
    PL-->>AP: NewSession, NewWindow, Respawn (crates/stratum-sessions/src/plan.rs:127)
    AP->>TM: start_tabs runs every step, a failure is recorded and the rest still run (crates/stratum-sessions/src/main.rs:531)
    AP->>TM: settle, then reorder only on request (crates/stratum-sessions/src/main.rs:588)
    Note over PL: INVARIANT: no step ends a window,<br/>crates/stratum-sessions/src/plan.rs:127
```

**What it shows.** Observe, plan, act, settle. The plan is a list of three kinds of step: create the session, add a window, or restart a command in a pane that exited.

**Why it is this way.** Two attaches that arrive together would both see no session and both create every tab, so the apply takes a file lock first (`crates/stratum-sessions/src/main.rs:487`). A new window takes its declared index when free, else goes after the last window, because an existing window is never moved aside (`crates/stratum-sessions/src/plan.rs:197`).

**Invariant:** a tab with a running command yields no step, whatever changed in its declaration (`crates/stratum-sessions/src/plan.rs:152`).

## WS-03.3 From attach to the first prompt

```mermaid
flowchart TB
    S1["bind private socket path for this container<br/>deploy/workspace/stratum-workspace-attach.sh:33"]
    S2{"binary present and no tmux session yet?<br/>deploy/workspace/stratum-workspace-attach.sh:362"}
    S3["apply with node default and member file<br/>deploy/workspace/stratum-workspace-attach.sh:376"]
    S4["a failure is logged and attach goes on<br/>deploy/workspace/stratum-workspace-attach.sh:377"]
    S5{"session exists after apply?<br/>deploy/workspace/stratum-workspace-attach.sh:386"}
    S6["fallback: seed the same eight tabs imperatively<br/>deploy/workspace/stratum-workspace-attach.sh:402"]
    S7["exec tmux attach-session<br/>deploy/workspace/stratum-workspace-attach.sh:446"]
    S1 --> S2
    S2 -- yes --> S3
    S2 -- no --> S5
    S3 --> S4
    S4 --> S5
    S5 -- no --> S6
    S5 -- yes --> S7
    S6 --> S7
```

**What it shows.** The launcher prefers the declared path and falls back to an older imperative seeding that creates the same eight tabs, so an image without the binary still opens a usable workspace.

**Why it is this way.** An apply that leaves no session must not leave the member with nothing, so the fallback is tested after apply and not only before it. Both paths mark windows as Stratum's own (`deploy/workspace/stratum-workspace-attach.sh:404`).

**Debt:** the launcher carries two implementations of the default tab set, the declared file and an inline imperative copy, and the imperative one embeds the Sessions tab's command as a long string (`deploy/workspace/stratum-workspace-attach.sh:409`, `deploy/workspace/sessions.toml:39`).

## WS-03.4 Tab states

```mermaid
stateDiagram-v2
    [*] --> Missing
    Missing --> Running: NewSession or NewWindow
    Running --> Exited: command exits and the window stays
    Running --> Closed: command exits and the window closes
    Exited --> Running: Respawn when on_exit is restart
    Closed --> Running: apply with reopen
    Closed --> Closed: apply without reopen
    Running --> Running: declaration changed, reported as drift
```

**What it shows.** Four states from `state`: missing, running, exited and closed. Only `restart` tabs come back by themselves. A closed tab returns only when the member asks with `--reopen`.

**Why it is this way.** A tab that closes with its command and was created earlier is recorded as seeded, so `apply` can tell closed from never created (`crates/stratum-sessions/src/plan.rs:102`, `crates/stratum-sessions/src/tmux.rs:45`). Changes after start are listed as `Changed` drift, never applied (`crates/stratum-sessions/src/plan.rs:217`).

**Invariant:** the declaration fingerprint covers command, directory, variable names and exit rule, never variable values (`crates/stratum-sessions/src/declare.rs:107`).

## WS-03.5 Picker and private server

```mermaid
flowchart TB
    PK["pick lists windows and reads one line<br/>crates/stratum-sessions/src/pick.rs:67"]
    CH["choice: number, r, q or unknown<br/>crates/stratum-sessions/src/pick.rs:30"]
    SEL["select-window on the chosen id<br/>crates/stratum-sessions/src/tmux.rs:325"]
    NI["no terminal means print once and return<br/>crates/stratum-sessions/src/pick.rs:75"]
    DRV["every tmux call names the private socket with -S<br/>crates/stratum-sessions/src/tmux.rs:145"]
    ENV["TMUX and TMUX_PANE removed from the child environment<br/>crates/stratum-sessions/src/tmux.rs:153"]
    SOCK["socket path fixed for the container<br/>deploy/workspace/stratum-workspace-attach.sh:33"]
    PK --> NI
    PK --> CH
    CH --> SEL
    PK --> DRV
    DRV --> ENV
    ENV --> SOCK
```

**What it shows.** The picker is a numbered prompt over the same driver. Every call, picker included, names the private server's socket and strips the variables that could resolve against another tmux.

**Why it is this way.** D09 puts one private tmux server in each member's workspace so scrollback, paste buffers and tab lists stay inside that boundary (`docs/design/agent-runtime.md:30`). The host-side `stratum-fleet` is a separate chooser for people with workspaces on several nodes, run only on a trusted login machine and never inside a workspace (`deploy/workspace/stratum-fleet:1`).

## WS-03.6 Optional animation tab

```mermaid
flowchart TB
    A["Member adds a tab with its own command<br/>crates/stratum-sessions/src/declare.rs:279"]
    B{"Visible in tmux?<br/>crates/stratum-animate/src/main.rs:105"}
    C["Wait for a viewer or key press<br/>crates/stratum-animate/src/main.rs:201"]
    D["Read local telemetry snapshots<br/>crates/stratum-animate/src/main.rs:186"]
    E["Generate a character or terrain locally<br/>crates/stratum-animation/src/voice.rs:96"]
    F["Write changed terminal rows<br/>crates/stratum-animate/src/main.rs:64"]
    G["Optional recording from a single snapshot<br/>crates/stratum-animate/src/main.rs:82"]
    A --> B
    B -->|Hidden after first frame| C
    B -->|Federation| D
    B -->|Other scenes| E
    D --> F
    E --> F
    A -->|cast option| G
```

**What it shows.** A member can run a visual tool in a normal tab. The federation view reads the same frame files as other telemetry viewers. It marks a missing expected peer as awaiting a frame. The positions are illustrative. CPU, memory and sample age come from the files (`crates/stratum-animate/src/telemetry.rs:20`), and the scene is drawn from them by `render` (`crates/stratum-animation/src/lib.rs:150`).

**Why it is this way.** Reading a frame signals demand for remote samples. After the initial draw, the idle loop checks visibility before polling again (`crates/stratum-animate/src/main.rs:171`, `crates/stratum-animate/src/main.rs:196`). The capybara simulates voice states locally. A federation recording includes the displayed aliases and readings, so use synthetic fixtures for a public demonstration.
