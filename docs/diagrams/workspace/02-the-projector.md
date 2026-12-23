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
  - crates/stratum-skills/src/project/tests.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

`stratum-skills project` is tier 2 of D15: on every attach it makes each harness see the workspace's agent environment without touching what the member configured themselves (`crates/stratum-skills/src/project.rs:1`). It reads the registry and the optional profile, asks which services answer now, and writes MCP servers, hooks, settings keys and instruction blocks into the harness files in each harness's own format (`crates/stratum-skills/src/project.rs:5`). It then links skills and writes a short managed block telling the agent how to find the rest.

Three properties carry the design. The output is a pure function of the profile, the registry, the harness and the services that answer now, so two runs give identical bytes (`crates/stratum-skills/src/project.rs:41`). An ownership ledger records every entry the projector wrote and for which feature, so it removes only those and never edits anything else (`crates/stratum-skills/src/project.rs:59`). A feature whose requirements do not all answer is omitted whole (`crates/stratum-skills/src/project.rs:44`).

This topic does not cover the skill store the links point into (WS-04), nor the profile grammar (WS-01), nor `edit.rs`'s per-format editing beyond its refusal type. The golden-file tests D15 promises per harness were not read here.

The per-harness golden files D15 promises are checked by one test (`crates/stratum-skills/src/project/tests.rs:240`).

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
    AT->>PJ: project with registry, profile, ledger path (crates/stratum-skills/src/project.rs:577)
    PJ->>PJ: take exclusive lock beside the ledger (crates/stratum-skills/src/project.rs:580)
    PJ->>LG: read ledger (crates/stratum-skills/src/project.rs:601)
    PJ->>RC: judge every feature's requirements (crates/stratum-skills/src/project.rs:360)
    RC-->>PJ: applied or omitted with reasons (crates/stratum-skills/src/reach.rs:44)
    PJ->>PJ: plan what every file should hold (crates/stratum-skills/src/project.rs:604)
    loop each target other than the two markdown files
        PJ->>LG: save old plus new entries (crates/stratum-skills/src/project.rs:1190)
        PJ->>HF: write file only when text differs (crates/stratum-skills/src/project.rs:1207)
        PJ->>LG: save the settled entries (crates/stratum-skills/src/project.rs:1210)
    end
    PJ->>PJ: check the written files for stale tool names and dead hooks, plan a notices block (crates/stratum-skills/src/project.rs:642)
    PJ->>HF: link skills then write instruction blocks last (crates/stratum-skills/src/project.rs:644)
    Note over PJ: INVARIANT: the ledger is written before a file changes,<br/>so an interrupted run can still be undone, crates/stratum-skills/src/project.rs:1205
```

**What it shows.** One attach: lock, read, probe, plan, then a write per file bracketed by two ledger saves. The two instruction files come last because they carry the skills block that depends on what was linked, and the notices block that depends on what the other files now hold.

Before the instruction files are written, the projector reads back what this run left: MCP tools named in the member's own instruction files whose server nothing here provides, and hooks in any harness's hook file, the owner's included, whose program does not exist (`crates/stratum-skills/src/project.rs:723`, `crates/stratum-skills/src/project.rs:846`, `crates/stratum-skills/src/project.rs:1065`). These, with any `essential` feature left out, go in the report and in one managed block, `projector-notices`, in `CLAUDE.md` and `AGENTS.md`, so agents are told what is missing rather than assuming it (`crates/stratum-skills/src/project.rs:880`, `crates/stratum-skills/src/project.rs:734`).

**Why it is this way.** The lock is taken before anything is read so a run that waited sees what the run before it left (`crates/stratum-skills/src/project.rs:578`). Saving the union of old and new entries first means a crash between the ledger write and the file write leaves the ledger a superset of the file.

**Invariant:** two attaches never interleave, because the run holds a file lock named after the ledger for its whole length (`crates/stratum-skills/src/project.rs:1102`).

## WS-02.2 What the ledger records

```mermaid
flowchart TB
    L["Ledger<br/>schema stratum-ledger/1, profile hash, registry hash<br/>crates/stratum-skills/src/ledger.rs:267"]
    F["files keyed by path under the home<br/>one Entries record per Target<br/>crates/stratum-skills/src/ledger.rs:279"]
    T["eleven targets, in write order<br/>crates/stratum-skills/src/ledger.rs:64"]
    E["Entries<br/>servers, hooks, settings, blocks, created<br/>crates/stratum-skills/src/ledger.rs:192"]
    H["HookRecord<br/>crates/stratum-skills/src/ledger.rs:145"]
    S["SettingRecord<br/>crates/stratum-skills/src/ledger.rs:158"]
    B["BlockRecord<br/>crates/stratum-skills/src/ledger.rs:181"]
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

**Debt:** the first ledger format, `{"servers": [...]}`, is still read and migrated by assuming every name belonged to the feature `registry` in every file with servers, with a one-off cleanup of the old flat OpenCode shape (`crates/stratum-skills/src/ledger.rs:11`, `crates/stratum-skills/src/ledger.rs:210`).

## WS-02.3 Two features claim one slot

```mermaid
flowchart TB
    CL["each (harness, key) collects its claimants<br/>crates/stratum-skills/src/profile.rs:938"]
    ONE{"one claimant?"}
    RS{"a resolve entry names an owner or a chain?"}
    SOLE["Verdict Sole<br/>crates/stratum-skills/src/profile.rs:942"]
    OWN["Verdict Owner or Chain<br/>crates/stratum-skills/src/profile.rs:943"]
    CLASH["Clash, with the hint to name one owner or an ordered chain<br/>crates/stratum-skills/src/profile.rs:950"]
    NOWR["slot written for nobody, run ends in an error<br/>crates/stratum-skills/src/project.rs:403"]
    OMIT["owner omitted so slot left empty and noted<br/>crates/stratum-skills/src/project.rs:410"]
    CHN["chain merges only the claimants that are applied<br/>crates/stratum-skills/src/project.rs:416"]
    OVL["a key and a dotted child in one harness overlap and no resolve can settle it<br/>crates/stratum-skills/src/profile.rs:960"]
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

**Why it is this way.** An unresolved clash writes nothing for that slot and removes what was written for it before, while everything else is still projected (`crates/stratum-skills/src/project.rs:48`). The profile checker fails a file with unresolved clashes (`crates/stratum-skills/src/profile.rs:818`).

**Invariant:** `[[resolve]]` takes exactly one of `owner` and `chain`, and a chain cannot repeat or leave out a feature that sets the key (`crates/stratum-skills/src/profile.rs:888`, `crates/stratum-skills/src/profile.rs:913`).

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
    JUDGE["any failing reason omits the whole feature<br/>crates/stratum-skills/src/project.rs:360"]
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
    PL["plan<br/>crates/stratum-skills/src/project.rs:440"]
    CJ["claude.json, mcp.json: servers<br/>crates/stratum-skills/src/ledger.rs:36"]
    CS["claude settings: hooks and keys<br/>crates/stratum-skills/src/project.rs:323"]
    CX["codex config: servers and keys<br/>crates/stratum-skills/src/project.rs:324"]
    HK["codex hooks.json and antigravity hooks.json: hooks<br/>crates/stratum-skills/src/ledger.rs:57"]
    AG["antigravity mcp_config: servers, gemini settings keys only<br/>crates/stratum-skills/src/project.rs:325"]
    OC["opencode config: servers and keys<br/>crates/stratum-skills/src/project.rs:326"]
    MD["CLAUDE.md and AGENTS.md: one block per feature plus the skills block<br/>crates/stratum-skills/src/project.rs:330"]
    NOMD["antigravity and opencode get no instruction block<br/>crates/stratum-skills/src/project.rs:334"]
    SK["skills linked into four skill directories, copies moved to retired<br/>crates/stratum-skills/src/project.rs:1215"]
    PL --> CJ
    PL --> CS
    PL --> CX
    PL --> HK
    PL --> AG
    PL --> OC
    PL --> MD
    MD --> NOMD
    PL --> SK
```

**What it shows.** Each target is written in its own format. Instruction text and the skills block reach only Claude Code and Codex.

**Why it is this way.** Each hook goes to the file of the harness it names: Claude Code's settings, Codex's `~/.codex/hooks.json` or Antigravity's `~/.gemini/config/hooks.json`; OpenCode has no hook file. A real skill directory with a catalogued name is moved to a `.retired` sibling, never deleted (`crates/stratum-skills/src/project.rs:27`).

**Invariant:** instruction text can name only Claude Code or Codex; the profile parser refuses any other harness (`crates/stratum-skills/src/profile.rs:1028`), so `md_target`'s `None` arm is never reached from a valid profile (`crates/stratum-skills/src/project.rs:334`).

**Invariant:** a file that exists but cannot be read is treated as the owner's and the run fails, never as an empty file to overwrite (`crates/stratum-skills/src/project.rs:1149`).
