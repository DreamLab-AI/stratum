---
id: WS-01
title: Workspace anatomy and the profile
area: workspace
governing:
  - docs/design/agent-runtime.md
  - docs/guides/workspace-defaults.md
  - docs/expectations/step-4b-profile.md
  - docs/design/ADR.md
adrs: [D09, D15, D28]
sources:
  - crates/stratum-skills/src/profile.rs
  - crates/stratum-controller/src/api/sessions.rs
  - crates/stratum-controller/src/api/workspace.rs
  - crates/stratum-node-core/src/installations.rs
  - crates/stratum-node-core/src/profile.rs
  - crates/stratum-node-core/src/workspace.rs
  - deploy/workhorse/profile.toml
  - deploy/workhorse/tools.toml
  - deploy/workhorse/mcp.json
  - deploy/examples/profile.example.toml
  - docs/design/ADR.md
  - docs/design/agent-runtime.md
  - docs/guides/workspace-defaults.md
  - docs/expectations/step-4b-profile.md
  - crates/stratum-controller/src/work/slots.rs
  - crates/stratum-store/src/slot.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

A member's workspace is one container per member, one fixed-size disk slot mounted at `/workspace`, and an agent environment declared as data. This topic maps that anatomy and the profile document that declares the environment. It does not cover how the projector writes the profile out (WS-02), the session plane (WS-03), or what the runner does inside the container (held for a later pass).

"Profile" names three unrelated things in this repository. The workspace profile is a TOML document of features (`crates/stratum-skills/src/profile.rs:48`). The member's pod profile is a JSON-LD card at a fixed path (`crates/stratum-node-core/src/profile.rs:32`). The runner's `workspace` profile is a container hardening class (`docs/guides/workspace-defaults.md:5`). Only the first is meant when this corpus says "the profile".

D15 declares the environment in three tiers (`docs/design/ADR.md:80`, `docs/design/ADR.md:81`, `docs/design/ADR.md:85`): policy applied by the runner at container creation, projection applied by one projector on every attach, and services outside the workspace reached over sockets. A feature is data and runs no code (`docs/design/ADR.md:79`).

The attach path is the one place the controller touches the workspace on a member's behalf: it ensures a slot and a worker, then mints a single-use ticket that the stream call consumes (`crates/stratum-controller/src/api/sessions.rs:602`, `crates/stratum-controller/src/api/sessions.rs:838`). Since D28 a ticket minted through a listed browser origin records that origin, and only a browser upgrade from the same origin can spend it (`crates/stratum-controller/src/api/sessions.rs:431`).

**Tension (D15 tier names vs D09 skill tiers):** D15 numbers its layers tier 1 policy, tier 2 projection, tier 3 services (`docs/design/ADR.md:80`), while the runtime design numbers skill layers tier 0, 1 and 2 (`docs/design/agent-runtime.md:75`, `docs/design/agent-runtime.md:79`). The same word means two different ladders in two records.

## For the business

Every member gets a private working environment of their own: a disk that survives restarts, a set of coding assistants, and tools that are switched on only when the service behind them is actually available. The environment is described in a plain list of features that an administrator can read and check offline. A feature that needs a service which is down is left out and the member is told why, rather than failing half-way.

Some rules reach the member from above and cannot be changed by them, such as the collaboration floor. Others are the member's own. The member never receives a host account.

The honest state of this: the design is built and tested but, by the project's own account, accepted only once it has run on a real host (`docs/design/ADR.md:75`).

## WS-01.1 Three tiers of the environment

```mermaid
flowchart TB
    PR["profile document<br/>features as data<br/>docs/design/ADR.md:79"]
    T1["tier 1 policy<br/>runner at container creation<br/>docs/design/ADR.md:80"]
    T2["tier 2 projection<br/>stratum-skills project on every attach<br/>docs/design/ADR.md:81"]
    T3["tier 3 services outside the workspace<br/>reached over bind-mounted sockets<br/>docs/design/ADR.md:85"]
    FL["floor instruction file<br/>read-only at the managed-policy path<br/>docs/design/ADR.md:80"]
    LED["ownership ledger<br/>removes only what a feature wrote<br/>docs/design/ADR.md:82"]
    REQ["feature omitted while a required service does not answer<br/>docs/design/ADR.md:84"]
    HUB["MCP hub, node-shared in alpha.9<br/>docs/design/ADR.md:86"]
    PR --> T2
    T1 --> FL
    T2 --> LED
    T2 --> REQ
    REQ --> T3
    T3 --> HUB
    T1 -. members cannot alter .-> T2
```

**What it shows.** The profile feeds tier 2 only. Tier 1 is written by the runner before any member code runs, tier 2 is recomputed on each attach, and tier 3 is reached only for features whose `requires` entries answer.

**Why it is this way.** D15 rejected porting Agentbox's 4,350-line entrypoint and rejected a general plugin API, because both give boot-time code write access to the files agents edit (`docs/design/ADR.md:77`, `docs/design/ADR.md:91`). One attach-time layer alone could not write the floor tier or own a service, hence three.

**Invariant:** members cannot alter tier 1, because the floor file is bind-mounted read-only at the managed-policy path (`docs/design/ADR.md:80`, `docs/expectations/step-4b-profile.md:66`).

## WS-01.2 Container anatomy

```mermaid
flowchart TB
    subgraph WSC["workspace container, one per member"]
        direction TB
        HEAD["read-only image, cap-drop ALL, no-new-privileges<br/>network none, private IPC and cgroup<br/>docs/guides/workspace-defaults.md:5"]
        VOL["/workspace, fixed-size ext4 slot<br/>docs/guides/workspace-defaults.md:7"]
        REG["registry of local servers<br/>deploy/workhorse/mcp.json:3"]
        PRF["feature profile<br/>deploy/workhorse/profile.toml:8"]
        TOOLS["toolchain layers baked at build<br/>deploy/workhorse/tools.toml:15"]
    end
    subgraph OUT["outside the container"]
        direction TB
        SOCK["bind-mounted Unix sockets<br/>hub, memory, gateway, egress<br/>docs/design/ADR.md:85"]
        FLR["floor file, read-only<br/>docs/design/ADR.md:80"]
    end
    HEAD --> VOL
    VOL --> REG
    REG --> PRF
    PRF --> TOOLS
    TOOLS --> SOCK
    SOCK --> FLR
```

**What it shows.** The container has no network. Everything it reaches outside it comes through sockets the runner mounts, and what it carries inside is fixed by the image layers and two TOML files.

**Why it is this way.** D09 puts one large persistent volume at `/workspace`, separate from the per-session harness home and from the pod, so recreating the worker or upgrading the image leaves member work intact (`docs/design/agent-runtime.md:44`). The registry carries servers that need nothing outside the workspace, while the profile carries features that depend on optional tools or node services (`deploy/workhorse/profile.toml:2`).

**Debt:** the workhorse profile's own comment says the hub's host entry for `stratum-hub` must be added to the workspace by hand (`deploy/workhorse/profile.toml:13`).

## WS-01.3 Profile structure

```mermaid
flowchart TB
    DOC["RawProfile<br/>schema, skills, feature list, resolve list<br/>crates/stratum-skills/src/profile.rs:654"]
    SCH["schema must equal stratum-profile/1<br/>crates/stratum-skills/src/profile.rs:48"]
    SK["skills member = search or link<br/>crates/stratum-skills/src/profile.rs:627"]
    FEAT["RawFeature<br/>name, essential, replaces, requires, env, mcp, instruction, hook, setting<br/>crates/stratum-skills/src/profile.rs:673"]
    RES["resolve entries name an owner or a chain for a contested key<br/>crates/stratum-skills/src/profile.rs:739"]
    REQK["requirement kinds<br/>hub, capability, socket, sidecar, command<br/>crates/stratum-skills/src/profile.rs:157"]
    HOOK["hook events, a closed list per harness:<br/>nine for Claude Code, eight for Codex, two for Antigravity<br/>crates/stratum-skills/src/profile.rs:63"]
    HAR["harness is claude, codex, antigravity (or agy) or opencode<br/>crates/stratum-skills/src/profile.rs:97"]
    RSV["feature names registry and projector-notices are reserved<br/>crates/stratum-skills/src/profile.rs:51"]
    DOC --> SCH
    DOC --> SK
    DOC --> FEAT
    DOC --> RES
    FEAT --> REQK
    FEAT --> HOOK
    FEAT --> HAR
    FEAT --> RSV
```

**What it shows.** One document, a list of features, and a list of explicit resolutions for settings two features both claim. Every table rejects unknown keys, so a typo is an error and not a silently dropped hook (`crates/stratum-skills/src/profile.rs:653`).

**Why it is this way.** The hook event list is closed on purpose, because a misspelt event never fires, which for a security hook is silent failure (`crates/stratum-skills/src/profile.rs:61`). The member-skills choice defaults to `search` and linking is the profile author's explicit choice, since a linked skill is loaded by the harness without the notice discovery adds (`crates/stratum-skills/src/profile.rs:620`).

A hook names its harness, and the event must be on that harness's list: Claude Code's nine, Codex's eight, Antigravity's two (`crates/stratum-skills/src/profile.rs:63`, `:78`, `:93`). OpenCode takes no hooks, and an Antigravity hook takes no matcher (`crates/stratum-skills/src/profile.rs:1050`). A feature may be marked `essential`, so that leaving it out is a warning the projector also tells agents about, and may `replace` other features of the same profile, one level deep (`crates/stratum-skills/src/profile.rs:517`, `:521`, `:1126`).

**Debt:** the nine Claude Code hook event names were "seen in a working Claude Code settings file" and are not checked against the harness's own source (`crates/stratum-skills/src/profile.rs:61`), and the two Antigravity names are likewise only the keys seen working (`crates/stratum-skills/src/profile.rs:93`).

**Invariant:** the name `registry` cannot be used by a profile feature, because the MCP registry is projected as that implicit feature, and `projector-notices` is kept for the projector's own instruction block (`crates/stratum-skills/src/profile.rs:1163`, `:1168`).

## WS-01.4 Ensure and attach

```mermaid
sequenceDiagram
    autonumber
    participant CL as stratum attach client
    participant AT as attach<br/>crates/stratum-controller/src/api/sessions.rs
    participant RN as runner
    participant SH as stream_handshake<br/>crates/stratum-controller/src/api/sessions.rs
    CL->>AT: signed attach request with session name (crates/stratum-controller/src/api/sessions.rs:602)
    Note over AT: replayed signing event refused,<br/>crates/stratum-controller/src/api/sessions.rs:610
    AT->>AT: ensure_assigned_slot reads slot inventory once<br/>(crates/stratum-controller/src/api/sessions.rs:494)
    AT->>RN: ensure_workspace for owner, generation, slot<br/>(crates/stratum-controller/src/api/sessions.rs:647)
    RN-->>AT: ensured, reused or new
    Note over AT: membership generation and suspension rechecked after the container starts,<br/>crates/stratum-controller/src/api/sessions.rs:653
    AT-->>CL: single-use ticket, lifetime 30 seconds<br/>(crates/stratum-controller/src/api/sessions.rs:53)
    CL->>SH: websocket upgrade carrying the ticket (crates/stratum-controller/src/api/sessions.rs:838)
    Note over SH: subscribes to revocations BEFORE taking the ticket,<br/>crates/stratum-controller/src/api/sessions.rs:855
    SH->>SH: slot must still be Assigned to this owner and generation<br/>(crates/stratum-controller/src/api/sessions.rs:873)
    SH->>RN: connect to runner and bridge the pty stream<br/>(crates/stratum-controller/src/api/sessions.rs:927)
```

**What it shows.** Attach is two calls. The first, always signed, makes sure a slot and a worker exist and hands back a ticket. The second spends the ticket on a websocket and bridges it to the runner's terminal stream. From the `stratum` client the second call is signed too; from a browser page (D28) it carries no signature, only the ticket in `Sec-WebSocket-Protocol`, and the controller accepts it only from the canonical origin or a listed session browser origin, the same one the ticket was minted for (`crates/stratum-controller/src/api/sessions.rs:760`, `:790`).

**Why it is this way.** The revocation subscription is taken before the ticket is consumed so a suspension cannot slip between the state check and the bridge loop (`crates/stratum-controller/src/api/sessions.rs:853`). Suspending, removing or cancelling the owner closes live attachments immediately (`crates/stratum-controller/src/api/sessions.rs:12`). A member may hold at most four live tickets and a further attach evicts the oldest (`crates/stratum-controller/src/api/sessions.rs:58`).

**Invariant:** a ticket is bound to the owner, generation and slot it was issued for, and the stream call refuses a ticket whose slot is no longer assigned to that owner (`crates/stratum-controller/src/api/sessions.rs:873`).

## WS-01.5 Slot states

```mermaid
stateDiagram-v2
    [*] --> free
    free --> reserved: reserved at consent
    reserved --> assigned: runner wrote its marker
    assigned --> wipe_pending: owner pod data purged
    reserved --> wipe_pending: released early
    assigned --> wipe_pending: released early
    wipe_pending --> free: wipe finished
    free --> quarantined: marker or emptiness mismatch
    reserved --> quarantined: marker or emptiness mismatch
    assigned --> quarantined: marker or emptiness mismatch
    wipe_pending --> quarantined: wipe refused for marker or filesystem
    quarantined --> assigned: reinstate when marker and filesystem match
    quarantined --> free: administrator wipe
```

**What it shows.** A slot is free, reserved, assigned, waiting for a wipe or quarantined. Release and reinstate are the administrator routes that move it. The state names are the enum's (`crates/stratum-node-core/src/installations.rs:592`), the release path is stated at `crates/stratum-controller/src/api/workspace.rs:7`, and reinstate at `crates/stratum-controller/src/api/workspace.rs:9`.

**Why it is this way.** A wipe records its intent first and holds no controller lock across the runner call, which can take 30 minutes (`crates/stratum-controller/src/api/workspace.rs:25`). The edges into `quarantined` are drawn from the enum's own description of a mismatch, not from a single transition function (`crates/stratum-node-core/src/installations.rs:602`).

**Invariant:** the edges into `quarantined` are two tables, not the enum: the slot reconcile's matrix `plan` quarantines from `free`, `reserved` or `assigned` (`crates/stratum-controller/src/work/slots.rs:846`), and a wipe the runner refuses for a mismatch quarantines from the slot's current state, `wipe_pending` or `quarantined` (`crates/stratum-controller/src/api/workspace.rs:47`). The store checks only that the state has not changed since it was read (`crates/stratum-store/src/slot.rs:803`).
