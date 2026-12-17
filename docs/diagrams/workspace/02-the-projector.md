---
id: WS-02
title: The projector
area: workspace
governing:
  - docs/expectations/step-4b-profile.md
  - docs/design/ADR.md
adrs: [D15]
sources:
  - crates/stratum-skills/src/profile.rs
  - crates/stratum-skills/src/project.rs
  - crates/stratum-skills/src/blocks.rs
  - crates/stratum-skills/src/ledger.rs
  - crates/stratum-skills/src/bindings.rs
  - crates/stratum-skills/src/hub.rs
  - crates/stratum-skills/src/edit.rs
  - crates/stratum-skills/src/reach.rs
  - docs/design/ADR.md
  - docs/expectations/step-4b-profile.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-skills project` is tier 2 of D15: on every attach it makes each harness see the workspace's agent environment without touching what the member configured themselves (`crates/stratum-skills/src/project.rs:1`). It reads the registry and the optional profile, asks which services answer now, and writes MCP servers, hooks, settings keys and instruction blocks into the harness files in each harness's own format (`crates/stratum-skills/src/project.rs:5`). It then links skills and writes a short managed block telling the agent how to find the rest.

Three properties carry the design. The output is a pure function of the profile, the registry, the harness and the services that answer now, so two runs give identical bytes (`crates/stratum-skills/src/project.rs:39`). An ownership ledger records every entry the projector wrote and for which feature, so it removes only those and never edits anything else (`crates/stratum-skills/src/project.rs:57`). A feature whose requirements do not all answer is omitted whole (`crates/stratum-skills/src/project.rs:42`).

This topic does not cover the skill store the links point into (WS-04), nor the profile grammar (WS-01), nor `edit.rs`'s per-format editing beyond its refusal type. The golden-file tests D15 promises per harness were not read here.

**Debt:** the projector is declared security-relevant and promises golden-file tests per harness (`docs/design/ADR.md:89`), but this topic read none of them, and `HOOK_EVENTS` is admitted to be unchecked against the harness (`crates/stratum-skills/src/profile.rs:53`).

## For the business

When a member opens their workspace, their coding assistants are set up automatically: the right tools are connected, the reminders and safety hooks are in place and the assistants are told where to look for skills. If a tool depends on a service that is not running, that tool is simply not offered for that session and the member is told why. It returns by itself next time.

The member's own settings are protected. The set-up only ever changes what it put there, and it can take its own work away again when an administrator removes a feature, leaving the member's choices alone. If two features want the same setting, the administrator must say which wins. Until they do, neither is written.

## WS-02.1 One projection run

```mermaid
sequenceDiagram
    autonumber
    participant AT as attach script
    participant PJ as project<br/>crates/stratum-skills/src/project.rs
    participant LG as Ledger<br/>crates/stratum-skills/src/ledger.rs
    participant RC as probe_with_hub<br/>crates/stratum-skills/src/reach.rs
    participant HF as harness files
    AT->>PJ: project with registry, profile, ledger path (crates/stratum-skills/src/project.rs:468)
    PJ->>PJ: take exclusive lock beside the ledger (crates/stratum-skills/src/project.rs:471)
    PJ->>LG: read ledger (crates/stratum-skills/src/project.rs:492)
    PJ->>RC: judge every feature's requirements (crates/stratum-skills/src/project.rs:274)
    RC-->>PJ: applied or omitted with reasons (crates/stratum-skills/src/reach.rs:44)
    PJ->>PJ: plan what every file should hold (crates/stratum-skills/src/project.rs:495)
    loop each target other than the two markdown files
        PJ->>LG: save old plus new entries (crates/stratum-skills/src/project.rs:701)
        PJ->>HF: write file only when text differs (crates/stratum-skills/src/project.rs:718)
        PJ->>LG: save the settled entries (crates/stratum-skills/src/project.rs:721)
    end
    PJ->>HF: link skills then write instruction blocks last (crates/stratum-skills/src/project.rs:533)
    Note over PJ: INVARIANT: the ledger is written before a file changes,<br/>so an interrupted run can still be undone, crates/stratum-skills/src/project.rs:716
```

**What it shows.** One attach: lock, read, probe, plan, then a write per file bracketed by two ledger saves. The two instruction files come last because they carry the skills block that depends on what was linked.

**Why it is this way.** The lock is taken before anything is read so a run that waited sees what the run before it left (`crates/stratum-skills/src/project.rs:469`). Saving the union of old and new entries first means a crash between the ledger write and the file write leaves the ledger a superset of the file.

**Invariant:** two attaches never interleave, because the run holds a file lock named after the ledger for its whole length (`crates/stratum-skills/src/project.rs:613`).

## WS-02.2 What the ledger records

```mermaid
flowchart TB
    L["Ledger<br/>schema stratum-ledger/1, profile hash, registry hash<br/>crates/stratum-skills/src/ledger.rs:232"]
    F["files keyed by path under the home<br/>one Entries record per Target<br/>crates/stratum-skills/src/ledger.rs:244"]
    T["nine targets, in write order<br/>crates/stratum-skills/src/ledger.rs:60"]
    E["Entries<br/>servers, hooks, settings, blocks, created<br/>crates/stratum-skills/src/ledger.rs:157"]
    H["HookRecord<br/>crates/stratum-skills/src/ledger.rs:111"]
    S["SettingRecord<br/>crates/stratum-skills/src/ledger.rs:123"]
    B["BlockRecord<br/>crates/stratum-skills/src/ledger.rs:146"]
    N["names, hashes and feature names only,<br/>never an expanded value<br/>crates/stratum-skills/src/ledger.rs:8"]
    L --> F
    F --> T
    F --> E
    E --> H
    E --> S
    E --> B
    L --> N
```

**What it shows.** The ledger is one JSON document keyed by file. Each file's record names the servers, hooks, settings keys and instruction blocks written and the feature that asked for each.

**Why it is this way.** It is deterministic by construction: sorted maps, fixed field order, no timestamps and no home-directory paths (`crates/stratum-skills/src/ledger.rs:5`). It holds no secret, because a `${VAR}` is resolved at projection time and the ledger never keeps the expanded value (`crates/stratum-skills/src/ledger.rs:8`).

**Debt:** the first ledger format, `{"servers": [...]}`, is still read and migrated by assuming every name belonged to the feature `registry` in every file with servers, with a one-off cleanup of the old flat OpenCode shape (`crates/stratum-skills/src/ledger.rs:11`, `crates/stratum-skills/src/ledger.rs:175`).

## WS-02.3 Two features claim one slot

```mermaid
flowchart TB
    CL["each (harness, key) collects its claimants<br/>crates/stratum-skills/src/profile.rs:872"]
    ONE{"one claimant?"}
    RS{"a resolve entry names an owner or a chain?"}
    SOLE["Verdict Sole<br/>crates/stratum-skills/src/profile.rs:876"]
    OWN["Verdict Owner or Chain<br/>crates/stratum-skills/src/profile.rs:877"]
    CLASH["Clash, with the hint to name one owner or an ordered chain<br/>crates/stratum-skills/src/profile.rs:884"]
    NOWR["slot written for nobody, run ends in an error<br/>crates/stratum-skills/src/project.rs:312"]
    OMIT["owner omitted so slot left empty and noted<br/>crates/stratum-skills/src/project.rs:319"]
    CHN["chain merges only the claimants that are applied<br/>crates/stratum-skills/src/project.rs:325"]
    OVL["a key and a dotted child in one harness overlap and no resolve can settle it<br/>crates/stratum-skills/src/profile.rs:894"]
    CL --> ONE
    ONE -- yes --> SOLE
    ONE -- no --> RS
    RS -- yes --> OWN
    RS -- no --> CLASH
    CLASH --> NOWR
    OWN --> OMIT
    OWN --> CHN
    CL --> OVL
```

**What it shows.** A slot with one claimant is simply written. With several it needs a `resolve` entry naming exactly one owner or an ordered chain. A chain concatenates list values from only the features that are applied.

**Why it is this way.** An unresolved clash writes nothing for that slot and removes what was written for it before, while everything else is still projected (`crates/stratum-skills/src/project.rs:46`). The profile checker fails a file with unresolved clashes (`crates/stratum-skills/src/profile.rs:762`).

**Invariant:** `[[resolve]]` takes exactly one of `owner` and `chain`, and a chain cannot repeat or leave out a feature that sets the key (`crates/stratum-skills/src/profile.rs:822`, `crates/stratum-skills/src/profile.rs:847`).

## WS-02.4 Service reach decides inclusion

```mermaid
flowchart TB
    REQ["Requirement kind<br/>crates/stratum-skills/src/reach.rs:44"]
    HUB["hub name: resident listed by the hub snapshot<br/>crates/stratum-skills/src/reach.rs:50"]
    CAP["capability id: live tool list for that installation<br/>crates/stratum-skills/src/reach.rs:51"]
    SOCK["socket path: must accept a connection<br/>crates/stratum-skills/src/reach.rs:52"]
    SIDE["sidecar name and port: socket name-port.sock in the sidecar directory<br/>crates/stratum-skills/src/reach.rs:53"]
    CMD["command name: must be on PATH<br/>crates/stratum-skills/src/reach.rs:56"]
    CONN["connect with 500 ms bound, then wait 300 ms for the peer<br/>crates/stratum-skills/src/reach.rs:143"]
    DROP["accepted then closed means the upstream is probably down<br/>crates/stratum-skills/src/reach.rs:166"]
    JUDGE["any failing reason omits the whole feature<br/>crates/stratum-skills/src/project.rs:274"]
    REQ --> HUB
    REQ --> CAP
    REQ --> SOCK
    REQ --> SIDE
    REQ --> CMD
    SOCK --> CONN
    SIDE --> CONN
    CONN --> DROP
    HUB --> JUDGE
    CAP --> JUDGE
    DROP --> JUDGE
    CMD --> JUDGE
```

**What it shows.** Five requirement kinds, three of which reduce to a bounded socket connect. A peer that accepts and drops the client does not count as answering. A feature with any failing requirement is omitted and the reasons go in the report.

**Why it is this way.** Merely finding a socket file would report a service whose upstream is down as healthy. The two time bounds (`crates/stratum-skills/src/reach.rs:33`, `crates/stratum-skills/src/reach.rs:36`) keep an attach from hanging on a dead peer.

**Debt:** the same word, `hub`, is checked against a snapshot of the resident hub rather than a live connection, so a hub route can be listed and still fail on first call (`crates/stratum-skills/src/hub.rs:91`).

## WS-02.5 What is written where

```mermaid
flowchart TB
    PL["plan<br/>crates/stratum-skills/src/project.rs:349"]
    CJ["claude.json, mcp.json: servers<br/>crates/stratum-skills/src/ledger.rs:36"]
    CS["claude settings: hooks and keys<br/>crates/stratum-skills/src/project.rs:247"]
    CX["codex config: servers and keys<br/>crates/stratum-skills/src/project.rs:248"]
    AG["antigravity mcp_config: servers, gemini settings keys only<br/>crates/stratum-skills/src/project.rs:249"]
    OC["opencode config: servers and keys<br/>crates/stratum-skills/src/project.rs:250"]
    MD["CLAUDE.md and AGENTS.md: one block per feature plus the skills block<br/>crates/stratum-skills/src/project.rs:254"]
    NOMD["antigravity and opencode get no instruction block<br/>crates/stratum-skills/src/project.rs:258"]
    SK["skills linked into four skill directories, copies moved to retired<br/>crates/stratum-skills/src/project.rs:726"]
    PL --> CJ
    PL --> CS
    PL --> CX
    PL --> AG
    PL --> OC
    PL --> MD
    MD --> NOMD
    PL --> SK
```

**What it shows.** Each target is written in its own format. Instruction text and the skills block reach only Claude Code and Codex.

**Why it is this way.** Claude hooks go only to Claude's settings, because no other harness's hook format is projected (`deploy/workhorse/profile.toml` carries this as a comment, read in WS-08). A real skill directory with a catalogued name is moved to a `.retired` sibling, never deleted (`crates/stratum-skills/src/project.rs:25`).

**Open:** a feature's `instruction` text for OpenCode or Antigravity is accepted by the profile grammar yet has no file to land in (`crates/stratum-skills/src/project.rs:254`). Whether the report says so was not read.

**Invariant:** a file that exists but cannot be read is treated as the owner's and the run fails, never as an empty file to overwrite (`crates/stratum-skills/src/project.rs:660`).
