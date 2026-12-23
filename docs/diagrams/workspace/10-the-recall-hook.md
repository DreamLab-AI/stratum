---
id: WS-10
title: The recall hook
area: workspace
governing:
  - docs/crates/stratum-recall.md
  - docs/design/single-owner-memory-pool.md
  - docs/design/ADR.md
adrs: [D15, D16]
sources:
  - crates/stratum-recall/src/main.rs
  - crates/stratum-recall/src/recall.rs
  - crates/stratum-recall/src/client.rs
  - crates/stratum-skills/src/project/tests.rs
  - deploy/workhorse/profile.toml
  - deploy/examples/owner-single-pool.profile.inc.toml
  - deploy/Dockerfile.workspace.workhorse
  - deploy/workspace/stratum-workspace-attach.sh
  - docs/crates/stratum-recall.md
  - docs/design/single-owner-memory-pool.md
  - docs/design/ADR.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

`stratum-recall` is one binary with one command, `hook <event>`, run by a coding harness at session start, on each prompt and at the end of a turn (`crates/stratum-recall/src/main.rs:124`). It reads the hook's JSON on standard input, searches the member's memory store and, where one exists, the read-only history carried over from an earlier deployment, and answers with a single labelled line of context (`crates/stratum-recall/src/recall.rs:370`). It has no library, no state of its own and no network: both stores are Unix sockets under `/run/memory` (`crates/stratum-recall/src/main.rs:78`, `crates/stratum-recall/src/main.rs:88`).

The code is in three files. `main.rs` parses options, reads the payload and turns every failure into exit 0 (`crates/stratum-recall/src/main.rs:129`). `recall.rs` holds what each event does behind a `Stores` trait, so its tests run without sockets (`crates/stratum-recall/src/recall.rs:370`). `client.rs` is one MCP connection per call, with the `initialize` handshake and a single deadline on every read and write (`crates/stratum-recall/src/client.rs:40`, `crates/stratum-recall/src/client.rs:143`).

The hook reaches the workspace through the profile (D15): the workhorse profile's `member-memory` feature is `essential`, requires the member store's socket and projects the hooks for Claude Code, Codex and Antigravity (`deploy/workhorse/profile.toml:64`). Memory itself, and D16's one-writer rule, are WS-06; this topic covers only the hook that reads and writes it.

## For the business

An AI assistant in a member's workspace forgets everything between sessions unless something reminds it. Stratum keeps each member's notes in their own memory store, but an assistant used that store only when it thought to. The recall hook removes that dependence: when a session starts and each time the member types a prompt, it looks up what the store holds about the current project and passes the few most relevant lines to the assistant, marked as information to weigh, never as orders.

The member can also speak to it directly. A prompt beginning `remember:` saves a note for the project, and `recall:` asks for a search without the usual relevance cut-off. At the end of each turn the hook records which commit the project was at, so the next session starts by knowing where the last one stopped.

It is built to stay out of the way. It sends only a handful of the prompt's words to the store, never the conversation. It refuses to repeat or save anything that looks like a password or key. If memory is slow or down it gives up within five seconds and the assistant carries on without it. It has been run by hand on one node's live stores; it has not yet been run from inside a harness on a node.

## WS-10.1 Where the hook sits

```mermaid
flowchart LR
    subgraph IMG["workhorse image"]
        BIN["/usr/local/bin/stratum-recall<br/>build fails without it<br/>deploy/Dockerfile.workspace.workhorse:180"]
    end
    subgraph PROF["profile, projected at attach"]
        FEAT["feature member-memory<br/>essential, requires the store's socket<br/>deploy/workhorse/profile.toml:64"]
        HC["Claude Code: SessionStart, UserPromptSubmit, Stop<br/>deploy/workhorse/profile.toml:82"]
        HX["Codex: the same three<br/>deploy/workhorse/profile.toml:106"]
        HA["Antigravity: PreInvocation, Stop<br/>deploy/workhorse/profile.toml:124"]
    end
    subgraph RUN["one hook run"]
        MAIN["main: options, payload, exit 0<br/>crates/stratum-recall/src/main.rs:124"]
        HANDLE["handle: what the event does<br/>crates/stratum-recall/src/recall.rs:370"]
    end
    subgraph SOCK["/run/memory"]
        MEM["memory.sock, member store<br/>read and write<br/>crates/stratum-recall/src/main.rs:78"]
        LEG["legacy.sock, history<br/>search and retrieve only<br/>crates/stratum-recall/src/recall.rs:153"]
    end
    FEAT --> HC
    FEAT --> HX
    FEAT --> HA
    HC --> MAIN
    HX --> MAIN
    HA --> MAIN
    BIN --> MAIN
    MAIN --> HANDLE
    HANDLE --> MEM
    HANDLE --> LEG
```

**What it shows.** How the binary gets into a workspace and what it talks to. The image installs it and its build runs `stratum-recall --help` under the runtime user, so an image without it fails to build (`deploy/Dockerfile.workspace.workhorse:176`, `deploy/Dockerfile.workspace.workhorse:181`). The profile names it in three harnesses' hook files, each with a 10-second harness timeout (`deploy/workhorse/profile.toml:83`). The attach script already exports `STRATUM_MEMORY_SOCKET` in every pane, which is the option's environment variable (`deploy/workspace/stratum-workspace-attach.sh:331`, `crates/stratum-recall/src/main.rs:78`).

**Why it is this way.** The feature is essential so that a workspace whose store does not answer is told memory is missing, rather than silently running without it; a test projects the shipped profile and fails if the feature, its flag or a hook is removed (`crates/stratum-skills/src/project/tests.rs:2832`). On a single-owner node with one memory pool, an include replaces the feature and passes the pool's socket, no history and the pool's server name on each hook's command line (`deploy/examples/owner-single-pool.profile.inc.toml:51`), because an option wins over the pane's variable in every harness (`docs/design/single-owner-memory-pool.md:44`).

**Invariant:** the history store is never written: `Sockets::call` refuses any tool but `memory_search` and `memory_retrieve` on it before a connection is opened (`crates/stratum-recall/src/recall.rs:153`).

## WS-10.2 One prompt, end to end

```mermaid
sequenceDiagram
    autonumber
    participant H as harness
    participant M as main<br/>crates/stratum-recall/src/main.rs
    participant R as handle<br/>crates/stratum-recall/src/recall.rs
    participant S as Session<br/>crates/stratum-recall/src/client.rs
    participant DB as memory server
    H->>M: hook UserPromptSubmit, JSON on stdin (crates/stratum-recall/src/main.rs:144)
    M->>M: STRATUM_RECALL_OFF set: answer nothing (crates/stratum-recall/src/main.rs:139)
    M->>R: event, payload, sockets, one deadline (crates/stratum-recall/src/main.rs:165)
    R->>R: project root and coding- namespace (crates/stratum-recall/src/recall.rs:241)
    R->>R: query: project name and up to 16 words (crates/stratum-recall/src/recall.rs:460)
    par one thread per namespace
        R->>S: open, initialize (crates/stratum-recall/src/client.rs:51)
        S->>DB: tools/call memory_search, limit 4 (crates/stratum-recall/src/recall.rs:171)
        DB-->>S: results
        S-->>R: rows, snippet or value (crates/stratum-recall/src/recall.rs:228)
    end
    R->>R: threshold, screen, rank, dedupe (crates/stratum-recall/src/recall.rs:300)
    R-->>M: hookSpecificOutput or injectSteps (crates/stratum-recall/src/recall.rs:488)
    M-->>H: one line on stdout, exit 0 (crates/stratum-recall/src/main.rs:167)
```

**What it shows.** The path of an ordinary prompt. The project is the nearest directory that is a child of `/projects` or holds `.git` (`crates/stratum-recall/src/recall.rs:244`), and its namespace is `coding-` and 20 hex digits of its path's SHA-256 (`crates/stratum-recall/src/recall.rs:259`). The query is the project's name followed by at most 16 words of three or more characters (`crates/stratum-recall/src/recall.rs:457`). Each search is its own connection with its own handshake (`crates/stratum-recall/src/recall.rs:163`). The answer is labelled untrusted data before the lines (`crates/stratum-recall/src/recall.rs:474`), and its shape depends on the harness: `injectSteps` for Antigravity, `hookSpecificOutput` for Claude Code and Codex (`crates/stratum-recall/src/recall.rs:490`, `crates/stratum-recall/src/recall.rs:493`).

**Why it is this way.** Antigravity calls its hook before every model invocation of a turn, so only the first invocation recalls (`crates/stratum-recall/src/recall.rs:379`), and that first call does both the session-start and the prompt work (`crates/stratum-recall/src/recall.rs:409`). Its fields can sit at the top level or inside protobuf-shaped objects, which `lookup` searches (`crates/stratum-recall/src/recall.rs:501`), and its working directory is the first `workspacePaths` entry with any `file://` removed (`crates/stratum-recall/src/recall.rs:534`).

**Invariant:** nothing from the conversation but the selected words reaches a store: the only query built from the prompt is the name plus the words taken by `WORD` (`crates/stratum-recall/src/recall.rs:460`).

## WS-10.3 Which lines are kept

```mermaid
flowchart TB
    Q["query"]
    P["project namespace<br/>every row except checkpoint<br/>crates/stratum-recall/src/recall.rs:318"]
    SH["project-state, personal-context<br/>member store, score 0.70 or more<br/>crates/stratum-recall/src/recall.rs:320"]
    HI["the same two in the history<br/>only when legacy.sock is a socket<br/>crates/stratum-recall/src/recall.rs:303"]
    SN["snippet: one line, 360 characters<br/>dropped if control character or credential-like<br/>crates/stratum-recall/src/recall.rs:265"]
    RK["rank: score, plus 1.0 for the project's own<br/>crates/stratum-recall/src/recall.rs:325"]
    SO["sort best first<br/>crates/stratum-recall/src/recall.rs:342"]
    DD["same text kept once<br/>crates/stratum-recall/src/recall.rs:346"]
    MX["at most 6 lines<br/>8 at session start with checkpoint and latest<br/>crates/stratum-recall/src/recall.rs:472"]
    Q --> P
    Q --> SH
    Q --> HI
    P --> SN
    SH --> SN
    HI --> SN
    SN --> RK --> SO --> DD --> MX
```

**What it shows.** The filter every recalled line passes. Up to five searches run in parallel threads, four results each (`crates/stratum-recall/src/recall.rs:306`, `crates/stratum-recall/src/recall.rs:44`). The project's own entries always count and rank above everything else, while the shared namespaces count only at or above the relevance threshold, which `recall:` lowers to zero (`crates/stratum-recall/src/recall.rs:461`). Each value is folded to one line and cut at a word boundary before the credential screen is applied (`crates/stratum-recall/src/recall.rs:274`).

**Why it is this way.** The history is searched only when its path is a live socket at the time of the call (`crates/stratum-recall/src/recall.rs:204`), and never when it names the member store itself, which would only repeat its hits (`crates/stratum-recall/src/recall.rs:141`). The hook never searches the namespace `*`, which took 1.6 to 2.0 seconds on the history against about 0.1 seconds for one namespace (`docs/crates/stratum-recall.md:49`).

**Open:** the threshold 0.70 is a constant measured on one node's history, where relevant entries scored 0.71 to 0.79 and an unrelated prompt at most 0.65; a store with another embedding model may need another value, and nothing measures that (`crates/stratum-recall/src/recall.rs:28`, `docs/crates/stratum-recall.md:51`).

**Tension:** the credential screen is a word and pattern match, broad on purpose, so it drops harmless entries that mention a password or a token as well as entries that hold one (`crates/stratum-recall/src/recall.rs:48`, `docs/crates/stratum-recall.md:56`).

## WS-10.4 What the hook writes

```mermaid
flowchart TB
    subgraph REM["prompt beginning remember:"]
        R1["not at SessionStart<br/>crates/stratum-recall/src/recall.rs:417"]
        R2["safe_note: 1 to 480 characters<br/>no control character, not credential-like<br/>crates/stratum-recall/src/recall.rs:280"]
        R3["store note-hash in the project namespace<br/>crates/stratum-recall/src/recall.rs:420"]
        R4["then store it as latest<br/>crates/stratum-recall/src/recall.rs:422"]
        R5["declined: say so<br/>crates/stratum-recall/src/recall.rs:427"]
    end
    subgraph STOP["Stop"]
        S1["git rev-parse --short=12 HEAD, 1 second<br/>crates/stratum-recall/src/main.rs:180"]
        S2["store checkpoint: Last session ended at HEAD<br/>crates/stratum-recall/src/recall.rs:391"]
    end
    subgraph START["SessionStart"]
        T1["retrieve checkpoint and latest<br/>crates/stratum-recall/src/recall.rs:431"]
    end
    CONF["a write counts on success or stored: true<br/>crates/stratum-recall/src/recall.rs:195"]
    R1 --> R2
    R2 -->|safe| R3 --> R4
    R2 -->|not safe| R5
    S1 --> S2
    R3 --> CONF
    S2 --> CONF
    S2 -. read back next session .-> T1
```

**What it shows.** The only writes the hook makes, all to the member store and all in the project's namespace. A saved note is stored twice, under a key derived from its hash and under `latest`, and the confirmation line appears only when the first store succeeded (`crates/stratum-recall/src/recall.rs:420`). The checkpoint is written at every `Stop` when the project is a git repository (`crates/stratum-recall/src/recall.rs:391`), and read back at the next session start with the latest note (`crates/stratum-recall/src/recall.rs:431`).

**Why it is this way.** A store answers either `success: true` (`stratum-memory`) or `stored: true` (a governed server), and the hook accepts both so the same binary works on a single-pool node (`crates/stratum-recall/src/recall.rs:195`). `git rev-parse` is given one second and killed after it, because a hook that waits on git would stall the turn (`crates/stratum-recall/src/main.rs:191`).

**Open:** `Stop`, `remember:` and the hook run by Claude Code itself had not been tried on a node when the crate page was written; only `SessionStart` and `UserPromptSubmit` were run by hand against live stores (`docs/crates/stratum-recall.md:5`).

## WS-10.5 A hook never blocks

```mermaid
flowchart TB
    A["bad arguments<br/>message on stderr, exit 0<br/>crates/stratum-recall/src/main.rs:129"]
    B["payload unreadable or not JSON<br/>exit 0, no answer<br/>crates/stratum-recall/src/main.rs:150"]
    C["one deadline for the run, 5 s by default<br/>crates/stratum-recall/src/main.rs:165"]
    D["every read and write ends at it<br/>crates/stratum-recall/src/client.rs:143"]
    E["handshake refused<br/>crates/stratum-recall/src/client.rs:59"]
    F["tool error, isError or success: false<br/>crates/stratum-recall/src/client.rs:90"]
    G["answer cut short at 4 MiB<br/>crates/stratum-recall/src/client.rs:138"]
    H["that search returns nothing<br/>the others still count<br/>crates/stratum-recall/src/recall.rs:311"]
    I["nothing found: no answer<br/>crates/stratum-recall/src/main.rs:167"]
    C --> D
    D --> H
    E --> H
    F --> H
    G --> H
    H --> I
```

**What it shows.** Every way a run can fail, and that none of them blocks the harness. Usage errors, which clap would report with exit status 2, are caught and turned into exit 0, because Claude Code and Codex read status 2 as "block this turn" (`crates/stratum-recall/src/main.rs:129`). Each store call is separate, so a store that is slow, refuses or answers out of shape costs only its own lines (`docs/crates/stratum-recall.md:69`).

**Why it is this way.** The budget is one deadline computed once from `--budget-ms`, so the total time across all connections is bounded, not each connection's (`crates/stratum-recall/src/main.rs:105`, `crates/stratum-recall/src/client.rs:146`). Nothing is retried or spooled: a hint that did not arrive is looked up again at the next prompt, and a checkpoint that was not stored is written again at the next `Stop` (`crates/stratum-recall/src/client.rs:8`, `docs/crates/stratum-recall.md:69`).

**Invariant:** `hook` exits 0 on every path, because every early return in `main` after parsing returns `ExitCode::SUCCESS` and the final line does the same (`crates/stratum-recall/src/main.rs:134`, `crates/stratum-recall/src/main.rs:140`, `crates/stratum-recall/src/main.rs:170`).
