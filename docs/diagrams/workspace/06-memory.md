---
id: WS-06
title: Memory
area: workspace
governing:
  - docs/design/agent-runtime.md
  - docs/guides/memory-grants.md
  - docs/guides/team-memory.md
  - docs/design/ADR.md
adrs: [D16]
sources:
  - crates/stratum-memory/src/main.rs
  - crates/stratum-memory/src/guard.rs
  - crates/stratum-memory/src/identity.rs
  - crates/stratum-memory/src/tenant_vectors.rs
  - crates/stratum-memory/src/compact.rs
  - crates/stratum-memory/src/team.rs
  - crates/stratum-node-core/src/memory.rs
  - docs/design/ADR.md
  - docs/guides/team-memory.md
  - docs/design/single-owner-memory-pool.md
  - deploy/workhorse/profile.toml
  - deploy/examples/owner-single-pool.profile.inc.toml
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

`stratum-memory` is one process per member: an MCP server over a Unix socket, backed by a Postgres database with the RuVector extension (`crates/stratum-memory/src/main.rs:1`). D16 keeps two memories distinct. Tenant memory is this server's own table in a database of the member's own. Shared memory is an operator's existing corpus written by a governed server, which this server may read but does not write (`docs/design/ADR.md:103`, `docs/design/ADR.md:105`).

D16 was amended on 19 December 2026 for single-owner nodes: there the governed server may be the workspace's only memory, and the member's `stratum-memory` is not started (`docs/design/ADR.md:99`, `docs/design/single-owner-memory-pool.md:5`). The workhorse profile declares this server in its `member-memory` feature rather than in the registry (`deploy/workhorse/profile.toml:64`), so the single-pool include's `shared-memory` feature, which `replaces` it, takes the server away from every harness (`deploy/examples/owner-single-pool.profile.inc.toml:30`, `deploy/examples/owner-single-pool.profile.inc.toml:32`). A node with more than one member keeps each member's own store.

The server tells the two apart by the table's shape. With `--schema auto`, a `public.memory_entries` table that has an `embedding` column is the shared layout and anything else is this server's own (`crates/stratum-memory/src/main.rs:652`). Policy lives in `guard.rs` as pure functions so it can be tested without Postgres, and `main.rs` calls `admit` before any argument is read (`crates/stratum-memory/src/guard.rs:94`, `crates/stratum-memory/src/main.rs:953`).

Three optional modes widen the surface: pinned semantic recall for a tenant (`tenant_vectors.rs`), a read-only compact view for shared reads (`compact.rs`), and a broker-only team store (`team.rs`). A second socket offers a grant to the node's controller for federated reads.

This topic does not cover how the controller verifies a grant and signs the answer (the wire shapes are in `crates/stratum-node-core/src/memory.rs`, and the checks are the node's), or the Postgres provisioning.

**Drift (D16 vs code):** D16 item 7 says the tenant schema has no vector column today and that semantic search is Step 4c work (`docs/design/ADR.md:109`), while `tenant_vectors::init` adds a vector, a pin and a digest column when the flag is set (`crates/stratum-memory/src/tenant_vectors.rs:8`).

**Open:** D16 says Step 4e needs caller identity at the service socket, which neither implementation has (`docs/design/ADR.md:115`), and the member socket defaults to mode 0666 with only its directory scoping access (`crates/stratum-memory/src/main.rs:127`).

## For the business

Each member has a private memory their assistants can write to and search, kept in a database of their own. Where an organisation already has a shared knowledge store, assistants can read from it but cannot change it: the governed system that owns it stays the only writer, so there is never a question of two systems corrupting one corpus.

A member can also let a named person on a trusted partner node read chosen parts of their memory, within strict limits on how much comes back. That is a grant, not a connection: nothing on the partner node can reach the database.

If the service that turns text into searchable form is down, search degrades visibly and writes that need it are refused rather than stored half-finished.

## WS-06.1 Schema modes and write policy

```mermaid
flowchart TB
    START["startup reads whether public.memory_entries has an embedding column<br/>crates/stratum-memory/src/main.rs:652"]
    AUTO{"schema argument"}
    AB["agentbox mode: the shared governed table<br/>crates/stratum-memory/src/guard.rs:22"]
    ST["stratum mode: this server's own table<br/>crates/stratum-memory/src/guard.rs:22"]
    BAIL["stratum requested on an agentbox table is refused<br/>crates/stratum-memory/src/main.rs:659"]
    WR["writes_enabled: stratum always, agentbox only with Unsafe or Owned<br/>crates/stratum-memory/src/guard.rs:82"]
    OWN["Owned: operator states the database is this server's own, one writer<br/>crates/stratum-memory/src/guard.rs:41"]
    UNS["Unsafe: bypasses D16, unsupported<br/>crates/stratum-memory/src/guard.rs:41"]
    START --> AUTO
    AUTO -- auto and column present --> AB
    AUTO -- auto and column absent --> ST
    AUTO -- stratum --> BAIL
    AUTO -- agentbox --> AB
    AB --> WR
    ST --> WR
    WR --> OWN
    WR --> UNS
```

**What it shows.** The mode comes from the schema flag and the table's shape. Write permission is a function of the mode and one of three states: refused, owned or unsafe.

**Why it is this way.** D16 puts one writer on shared memory so two writers are never live against one corpus (`docs/design/ADR.md:105`). `--own-database` is the honest escape for a database that is the member's own, and it keeps D16's one-writer rule (`crates/stratum-memory/src/guard.rs:41`).

**Debt:** several rules of the governed server are deliberately not reproduced here, so with the unsafe flag an upsert replaces metadata wholesale and a delete removes every row for a namespace and key whatever wrote it (`crates/stratum-memory/src/main.rs:49`).

## WS-06.2 Write refusal

```mermaid
sequenceDiagram
    autonumber
    participant CL as workspace client
    participant HR as handle_rpc<br/>crates/stratum-memory/src/main.rs
    participant GD as admit<br/>crates/stratum-memory/src/guard.rs
    participant TS as tool_store<br/>crates/stratum-memory/src/main.rs
    CL->>HR: tools call memory_store (crates/stratum-memory/src/main.rs:763)
    HR->>GD: admit mode, shared flag, tool name (crates/stratum-memory/src/main.rs:953)
    alt shared table is read-only
        GD-->>HR: Refusal naming the governed service (crates/stratum-memory/src/guard.rs:94)
        HR-->>CL: success false, isError true (crates/stratum-memory/src/guard.rs:340)
    else write allowed
        GD-->>HR: ok
        HR->>TS: store (crates/stratum-memory/src/main.rs:986)
        TS->>TS: embedding required when an embedder is configured (crates/stratum-memory/src/guard.rs:488)
        TS-->>CL: success true, embedded flag (crates/stratum-memory/src/main.rs:1069)
    end
    Note over GD: INVARIANT: a refused call never reaches argument parsing or a query,<br/>crates/stratum-memory/src/main.rs:952
```

**What it shows.** Policy is checked first. A refused write returns a normal tool result marked as a failure, with text that points at the governed service, and no SQL has run.

**Why it is this way.** D16 item 4 requires every tool call to say whether it worked, in both modes (`docs/design/ADR.md:106`). A configured embedder that fails refuses the store and writes nothing, because a row with no vector would be invisible to semantic search (`crates/stratum-memory/src/guard.rs:488`).

**Debt:** with no embedder configured, a store proceeds and writes a row with no embedding, which the file's own header lists among the gaps it chose not to close (`crates/stratum-memory/src/main.rs:47`).

## WS-06.3 Search paths

```mermaid
flowchart TB
    TS["tool_search, limit clamped 1 to 50<br/>crates/stratum-memory/src/main.rs:1139"]
    CP{"compact view?"}
    CO["compact options shape the result<br/>crates/stratum-memory/src/compact.rs:172"]
    MD{"schema mode"}
    STS["stratum: full text and substring match<br/>crates/stratum-memory/src/main.rs:1170"]
    TV{"tenant vectors on?"}
    HY["hybrid: literal hits first, then cosine similarity at least 0.55<br/>crates/stratum-memory/src/tenant_vectors.rs:133"]
    ABS["agentbox: vector search, expiry hidden, protected namespaces excluded on star<br/>crates/stratum-memory/src/main.rs:1225"]
    NB["namespace_bind: star means all but the protected list<br/>crates/stratum-memory/src/guard.rs:406"]
    EXP["rows whose expires_at is in the past are hidden<br/>crates/stratum-memory/src/guard.rs:431"]
    MAT["a filtered search ranks a materialised subset<br/>crates/stratum-memory/src/guard.rs:447"]
    TS --> CP
    CP -- yes --> CO
    CP -- no --> MD
    CO --> ABS
    MD -- stratum --> STS
    MD -- agentbox --> ABS
    STS --> TV
    TV -- yes --> HY
    ABS --> NB
    ABS --> EXP
    ABS --> MAT
```

**What it shows.** Three searches share one tool name. Stratum mode ranks by full text, with an optional pinned-vector blend. Shared mode ranks by vector and applies the governed server's two read rules, expiry and the protected-namespace list for the star namespace.

**Why it is this way.** The vector index returns a fixed candidate set and a `WHERE` clause only thins it, so a filtered search selects rows first in a materialised subquery and ranks them exactly (`crates/stratum-memory/src/guard.rs:437`). Only the unfiltered search uses index order. This copies the governed server's pair of forms.

**Invariant:** a row is hidden by expiry only when its `expires_at` starts with a date-time, Postgres accepts it as a timestamp and it is not after now. Anything else is shown, and the guards are ordered before the cast so one bad row cannot fail a read (`crates/stratum-memory/src/guard.rs:431`).

## WS-06.4 The grant socket

```mermaid
flowchart TB
    SOCK["--grant-socket opens a second listener on the same connection<br/>crates/stratum-memory/src/main.rs:379"]
    PERM["refused when the schema is agentbox and the database is not declared the member's own<br/>crates/stratum-memory/src/guard.rs:247"]
    CALL["call_grant_tool<br/>crates/stratum-memory/src/main.rs:932"]
    ADM["admit_grant: only memory_search and memory_retrieve<br/>crates/stratum-memory/src/guard.rs:197"]
    NS["a namespace is required and star is refused<br/>crates/stratum-memory/src/guard.rs:197"]
    LIM["search at most 10 rows with 300 character snippets<br/>crates/stratum-memory/src/guard.rs:108"]
    VAL["retrieve returns at most 3000 bytes with truncated and value_bytes<br/>crates/stratum-memory/src/guard.rs:117"]
    SOCK --> PERM
    PERM --> CALL
    CALL --> ADM
    ADM --> NS
    NS --> LIM
    NS --> VAL
```

**What it shows.** The grant socket is for the node's controller alone and is never mounted into a workspace. It offers two read tools, requires a named namespace and bounds what it returns.

**Why it is this way.** A shared corpus is not one member's to grant, so the socket is refused on an agentbox schema unless the operator declares the database the member's own (`crates/stratum-memory/src/guard.rs:247`). The federation envelope, kinds and bounds are in node-core (`crates/stratum-node-core/src/memory.rs:38`, `crates/stratum-node-core/src/memory.rs:55`), and that module checks shapes and bounds only, leaving trust and signatures to the node.

**Invariant:** every other tool is refused on the grant socket before any argument is read (`crates/stratum-memory/src/guard.rs:197`).

## WS-06.5 Embedding identity pin

```mermaid
flowchart TB
    PRB["fixed probe sentence embedded once at startup<br/>crates/stratum-memory/src/identity.rs:7"]
    FP["fingerprint: round to four places, hash, keep sixteen hex digits<br/>crates/stratum-memory/src/identity.rs:42"]
    PIN["pin format emb1-384 plus sixteen lowercase hex<br/>crates/stratum-memory/src/identity.rs:11"]
    CHK["startup compares the probe's fingerprint with the pin<br/>crates/stratum-memory/src/main.rs:282"]
    TVS["tenant rows store vector, pin and a sha256 of the value<br/>crates/stratum-memory/src/tenant_vectors.rs:43"]
    RD["a read uses a vector only if pin and digest still match the value<br/>crates/stratum-memory/src/tenant_vectors.rs:133"]
    BF["backfill re-embeds rows with a stale pin or digest, 32 at a time<br/>crates/stratum-memory/src/tenant_vectors.rs:74"]
    CAP["only the first 2500 characters are embedded<br/>crates/stratum-memory/src/tenant_vectors.rs:29"]
    PRB --> FP
    FP --> PIN
    PIN --> CHK
    CHK --> TVS
    TVS --> RD
    RD --> BF
    TVS --> CAP
```

**What it shows.** The pin is a short fingerprint of how a given embedding endpoint turns a fixed sentence into numbers. Every stored vector carries it, and a row whose pin or value digest no longer matches is treated as having no vector.

**Why it is this way.** An older writer may leave vector columns untouched, so the digest and model are checked on every read (`crates/stratum-memory/src/tenant_vectors.rs:2`). The fingerprint identifies geometry and does not authenticate the endpoint (`crates/stratum-memory/src/identity.rs:2`).

**Tension (identity vs authentication):** the pin is described as compatibility with the governed writer's version 1 pin and as not authenticating the endpoint (`crates/stratum-memory/src/identity.rs:1`), while the tenant vectors flag sends every value and query to that endpoint (`crates/stratum-memory/src/main.rs:117`). An endpoint that returns the right geometry receives the text.

## WS-06.6 Team store and compact view

```mermaid
flowchart TB
    TEAM["--team-space: a dedicated database, broker only<br/>crates/stratum-memory/src/team.rs:13"]
    TV["validates name, mode 600 and a private absolute directory<br/>crates/stratum-memory/src/team.rs:13"]
    TI["init: two tables, identity row pins space and embedding identity<br/>crates/stratum-memory/src/team.rs:31"]
    TC["call: a request carries actor, generation, role, expiry and dispatch<br/>crates/stratum-memory/src/team.rs:161"]
    TL["one MCP tool, team_memory<br/>crates/stratum-memory/src/team.rs:83"]
    CMP["--compact-search: read-only shared view<br/>crates/stratum-memory/src/main.rs:115"]
    CV["validate: the shared layout must answer a zero-row read with the expiry rule<br/>crates/stratum-memory/src/compact.rs:8"]
    TEAM --> TV
    TV --> TI
    TI --> TL
    TL --> TC
    CMP --> CV
```

**What it shows.** The team store and the compact view are two further modes with their own tool lists. Argument parsing refuses combining the compact view with the write flags, the grant socket, the team store or tenant vectors (`crates/stratum-memory/src/main.rs:115`).

**Why it is this way.** The team database must be empty or already the two expected tables, and a changed space or embedding identity is refused, so a team store cannot be silently repointed (`crates/stratum-memory/src/team.rs:31`). The broker alone holds the socket capability, and member sockets and the shared corpus never take part in that path (`crates/stratum-memory/src/team.rs:1`).

**Invariant:** the team request type refuses unknown fields, so a broker call carries exactly the fields it was built with (`crates/stratum-memory/src/team.rs:89`).

**Open:** the broker contract lists roles of reader, contributor and curator by operation (`docs/guides/team-memory.md:22`), and where those roles are granted to a member was not read in this topic's sources.

**Debt:** no broker is shipped in this repository: the team store trusts the actor, generation, role and expiry its caller supplies (`crates/stratum-memory/src/team.rs:89`), the only guard is the private socket's mode, and the guide warns that a process with that socket can assert any role (`docs/guides/team-memory.md:5`).
