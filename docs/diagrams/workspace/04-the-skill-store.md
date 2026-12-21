---
id: WS-04
title: The skill store
area: workspace
governing:
  - docs/design/extensions.md
  - docs/guides/extension-examples.md
  - docs/capabilities.md
  - docs/expectations/step-4b-profile.md
  - docs/design/skill-modules.md
adrs: [D15, D20, D29]
sources:
  - crates/stratum-skills/src/main.rs
  - crates/stratum-skills/src/catalogue.rs
  - crates/stratum-skills/src/build.rs
  - crates/stratum-skills/src/bundle.rs
  - crates/stratum-skills/src/closure.rs
  - crates/stratum-skills/src/audit.rs
  - crates/stratum-skills/src/check.rs
  - crates/stratum-skills/src/serve.rs
  - crates/stratum-skills/src/member.rs
  - crates/stratum-skills/src/layer.rs
  - crates/stratum-skills/src/filter.rs
  - crates/stratum-skills/src/lock.rs
  - crates/stratum-skills/src/stdlib.rs
  - deploy/skills/catalogue.toml
  - deploy/skills/meta.catalogue.toml
  - docs/design/agent-runtime.md
  - docs/design/extensions.md
  - docs/design/ADR.md
  - docs/design/skill-modules.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

The skill store is how a workspace learns what an agent can be taught to do. Skills are directories of instructions, and some need commands, sidecars, MCP servers or credentials to be useful. `stratum-skills` has one command per stage: `audit` finds what a skill appears to need, a human reviews that into a catalogue, `build` makes a content-addressed store from the catalogue, `check` decides inside a workspace which skills can work there, and `serve` offers them to every harness over one MCP surface (`crates/stratum-skills/src/main.rs:1`). `add` and `remove` change a second, member-written store on a running node. `tool-filter` is a separate use of the same binary: it limits which tools of another MCP server a harness may see.

The store is read-only in the workspace at `/run/skills` (`crates/stratum-skills/src/build.rs:36`). Each skill sits under its content digest and a relative link carries its name, so an edited skill never shadows an approved one (`crates/stratum-skills/src/build.rs:701`).

Since D29 (`docs/design/skill-modules.md:5`, amendment at `docs/design/ADR.md:19`), `build` also takes skill modules: `--module` names a directory with its own `catalogue.toml` and one complete directory per skill, and may be repeated (`crates/stratum-skills/src/main.rs:65`). A module entry must use `keep`, may not offer a skill the base catalogue merges or drops, may not reuse a bound installation, and a name offered by two modules is refused; a name only a module has becomes an overlay slot (`crates/stratum-skills/src/build.rs:147`, `crates/stratum-skills/src/build.rs:166`, `crates/stratum-skills/src/build.rs:184`, `crates/stratum-skills/src/build.rs:188`). With modules alone there is no base catalogue (`crates/stratum-skills/src/main.rs:63`). No module is installed by default; the published modules live under `skills/` in this repository.

This topic does not cover how the projector links Tier 0 skills into harness directories (WS-02), the image `bundle` and `closure` commands beyond naming them, or the contents of any single skill.

**Tension (D09 vs catalogue):** D09 describes a pinned native set of about five to ten daily-driver skills (`docs/design/agent-runtime.md:75`), while the reviewed catalogue marks one skill as Tier 0 (`deploy/skills/catalogue.toml:252`).

**Debt:** 102 of the catalogue's 132 entries have action `overlay`, meaning only a reviewed project replacement or a module may supply them, and a build without one does not carry them (`deploy/skills/catalogue.toml:9`, `crates/stratum-skills/src/build.rs:261`). The shipped catalogue alone therefore carries 15 skills (13 adapt, 2 keep).

## For the business

A skill is a packaged way of doing a job well, such as a review routine or a document tool. Every skill a workspace offers has been reviewed by an administrator first, and what it needs to run is written down. A skill whose needs are not met, because a tool is missing or a service is down, is hidden from the assistant, with the reason, so it is never offered and then fails.

Members can also add skills of their own. These are kept apart, labelled as made on this node and reviewed by nobody, and never replace an approved skill of the same name. An approved skill can be pinned so that it shows up in every assistant at once. At present the shipped catalogue pins one.

The member's own skills cannot widen where the workspace may connect to, and the store has a size ceiling that guards against accident, not against a determined author.

## WS-04.1 From audit to the store

```mermaid
flowchart TB
    SRC["a directory of skills from the source project"]
    AUD["audit reads each skill and records candidates:<br/>commands, MCP servers, endpoints, packages, host paths, credentials<br/>crates/stratum-skills/src/audit.rs:71"]
    REV["human review into catalogue.toml<br/>action keep, adapt, overlay, merge or drop<br/>crates/stratum-skills/src/catalogue.rs:37"]
    LD["catalogue load: names unique, every merge names a carried skill<br/>crates/stratum-skills/src/catalogue.rs:67"]
    BLD["build<br/>crates/stratum-skills/src/build.rs:125"]
    STG["stage: copy without dotfiles, rewrite text, record requirements<br/>crates/stratum-skills/src/build.rs:353"]
    DIG["digest over sorted paths, modes and lengths<br/>crates/stratum-skills/src/build.rs:701"]
    PLC["place tree at sha256 digest, link by name<br/>crates/stratum-skills/src/build.rs:373"]
    IDX["index.json and egress allowlist for carried skills<br/>crates/stratum-skills/src/build.rs:415"]
    SRC --> AUD
    AUD --> REV
    REV --> LD
    LD --> BLD
    BLD --> STG
    STG --> DIG
    DIG --> PLC
    PLC --> IDX
```

**What it shows.** Audit output is a list of candidates found by pattern. It feeds a reviewed table and nothing installs from it directly (`crates/stratum-skills/src/audit.rs:7`). Build is the only step that makes the store, and it reads requirements from the catalogue, not from the audit.

**Why it is this way.** The digest is SHA-256 over the rewritten tree with each path, mode and length, so the same input gives the same address (`crates/stratum-skills/src/build.rs:701`). An `overlay` entry is carried only when a reviewed project overlay supplies the skill, and an overlay must replace an existing carried skill, a declared overlay slot or a skill a module supplies (`crates/stratum-skills/src/build.rs:199`).

**Invariant:** the audit can over-report but never grants anything, because only the catalogue's lists reach the index (`crates/stratum-skills/src/audit.rs:7`).

**Open:** `deploy/skills/meta.catalogue.toml` entries are built only by concatenating two catalogues by hand, and an entry whose source directory is missing is reported as broken and fails a strict build (`deploy/skills/meta.catalogue.toml:6`).

## WS-04.2 Runtime check

```mermaid
sequenceDiagram
    autonumber
    participant CLI as check command<br/>crates/stratum-skills/src/main.rs
    participant CK as check<br/>crates/stratum-skills/src/check.rs
    participant LY as layer read<br/>crates/stratum-skills/src/layer.rs
    participant PB as probes
    CLI->>CK: check with stores, sidecar directory, registry, profile (crates/stratum-skills/src/check.rs:117)
    CK->>LY: read reviewed store and optional member store (crates/stratum-skills/src/layer.rs:67)
    LY-->>CK: layered skills, clashes, notes
    loop each distinct requirement, probed once
        CK->>PB: command on PATH (crates/stratum-skills/src/check.rs:237)
        CK->>PB: sidecar socket and bridge (crates/stratum-skills/src/check.rs:259)
        CK->>PB: MCP server answers tools list (crates/stratum-skills/src/check.rs:408)
        CK->>PB: credential variable set (crates/stratum-skills/src/check.rs:228)
    end
    CK->>CK: skill_status: available only when nothing is missing (crates/stratum-skills/src/check.rs:202)
    Note over CK: probes are shared, a requirement is tested once however many skills name it,<br/>crates/stratum-skills/src/check.rs:149
```

**What it shows.** Every requirement named by any skill is probed once, and each skill's availability is the conjunction of its own requirements' probes. An MCP requirement is resolved in a fixed order: unbound application, duplicate definition, hub resident, workspace prerequisite, pod application, then the registry.

**Why it is this way.** Sharing probes keeps the check cheap and its answers consistent between skills. Bounded timeouts (3 seconds to connect, 30 for an MCP answer) keep one dead dependency from stalling the pass (`crates/stratum-skills/src/check.rs:39`, `crates/stratum-skills/src/check.rs:40`).

**Debt:** the MCP requirement chain (duplicate, hub resident, workspace, pod application, registry) is written twice, in `check` and again in the discovery server, so a new dependency kind has to be added in both (`crates/stratum-skills/src/check.rs:165`, `crates/stratum-skills/src/serve.rs:265`).

## WS-04.3 Discovery server

```mermaid
sequenceDiagram
    autonumber
    participant HR as harness
    participant SV as serve<br/>crates/stratum-skills/src/serve.rs
    participant LY as Layered<br/>crates/stratum-skills/src/layer.rs
    HR->>SV: tools list (crates/stratum-skills/src/serve.rs:452)
    SV-->>HR: skills_search, skills_load, skills_list
    HR->>SV: skills_search with query and limit (crates/stratum-skills/src/serve.rs:527)
    SV->>LY: BM25 over name, description and SKILL.md of available skills
    SV-->>HR: ranked matches, each marked reviewed or member
    HR->>SV: skills_load with name (crates/stratum-skills/src/serve.rs:534)
    SV->>SV: refuse when unavailable, stamp digest and provenance
    SV-->>HR: SKILL.md text, up to 512 KiB (crates/stratum-skills/src/serve.rs:48)
    Note over SV: INVARIANT: nothing leaves the workspace, no prompt or query is sent anywhere,<br/>crates/stratum-skills/src/serve.rs:27
```

**What it shows.** One stdio MCP server that every harness registers, so all harnesses share a single discovery surface. Search and list cache availability for 30 seconds, and a load of a pod-backed skill rechecks immediately.

**Why it is this way.** D09 chose local discovery over cloud-judged prompt routing so that no prompt or rubric leaves the workspace (`docs/design/agent-runtime.md:76`). A member skill loads with a notice on the first line, because it was made on the node and reviewed by nobody (`crates/stratum-skills/src/serve.rs:18`).

**Invariant:** no prompt or query leaves the workspace; the only outbound contacts are readiness probes over Unix sockets (hub health, sidecar sockets, application readiness), and none carries the query (`crates/stratum-skills/src/serve.rs:27`, `crates/stratum-skills/src/serve.rs:256`, `crates/stratum-skills/src/serve.rs:268`).

## WS-04.4 Member store lifecycle

```mermaid
stateDiagram-v2
    [*] --> Absent
    Absent --> Present: add of the first skill
    Present --> Present: add under the lock, tree then link then index
    Present --> Present: remove, index then link then tree
    Present --> Full: add would exceed the limits
    Full --> Present: remove makes room
    Present --> Absent: last skill removed
```

**What it shows.** `add` takes one skill directory through the same reading and addressing as `build` but under member intake, which refuses a link that leaves the directory or a file over the size limit. A full store makes `add` exit with status 3.

**Why it is this way.** Every change holds an exclusive `flock`, and the order is tree, link, index (the reverse on removal) so a reader that follows the index always finds the files (`crates/stratum-skills/src/member.rs:235`, `crates/stratum-skills/src/member.rs:382`). The member store has no egress allowlist file, so a skill nobody reviewed never widens what the workspace may reach (`crates/stratum-skills/src/member.rs:5`).

**Invariant:** a store left larger than before and over its limits is refused with a distinct error and exit code (`crates/stratum-skills/src/member.rs:339`, `crates/stratum-skills/src/main.rs:348`).

**Debt:** the member store's limits (256 MiB, `crates/stratum-skills/src/member.rs:56`; 256 skills, `crates/stratum-skills/src/member.rs:59`) guard an honest author or tool, not a quota: whoever can run `add` can also write the directory (`crates/stratum-skills/src/member.rs:28`).

## WS-04.5 Layers and tool filters

```mermaid
flowchart TB
    REVS["reviewed store, read-only<br/>crates/stratum-skills/src/layer.rs:31"]
    MEMS["member store, same layout<br/>crates/stratum-skills/src/layer.rs:31"]
    RD["read: one list<br/>crates/stratum-skills/src/layer.rs:67"]
    CLASH["same name in both: the reviewed skill wins, the member one is hidden and reported<br/>crates/stratum-skills/src/layer.rs:8"]
    BAD["unreadable member index is noted and ignored,<br/>reviewed skills stay in discovery<br/>crates/stratum-skills/src/layer.rs:17"]
    TF["tool-filter: sits between harness and MCP server<br/>crates/stratum-skills/src/filter.rs:549"]
    GR["Grant: a tool passes only if its group is granted<br/>crates/stratum-skills/src/filter.rs:218"]
    DENY["other calls answered here, nothing run<br/>crates/stratum-skills/src/filter.rs:244"]
    REVS --> RD
    MEMS --> RD
    RD --> CLASH
    RD --> BAD
    TF --> GR
    GR --> DENY
```

**What it shows.** Two stores are read as one list with the reviewed store winning on a name clash. Separately, `tool-filter` gives a harness only the tools of the groups a profile grants, and answers any other call itself as a failed call.

**Why it is this way.** The member index is a file a member can write, so a bad one must not take the reviewed skills out of discovery (`crates/stratum-skills/src/layer.rs:17`). The grant is an allow list, so a server that gains a tool gives a harness nothing new until somebody puts the tool in a group (`crates/stratum-skills/src/filter.rs:22`). The filter writes out the message it parsed, never the client's bytes, so a line read two ways cannot be judged as one thing and run as another (`crates/stratum-skills/src/filter.rs:27`).

**Invariant:** the filter is not a sandbox. An agent with a shell can start the server's own command line tools, and the filter decides only what is offered through MCP (`crates/stratum-skills/src/filter.rs:32`).
