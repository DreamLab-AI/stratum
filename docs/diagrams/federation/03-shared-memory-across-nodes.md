---
id: FD-03
title: Shared memory across nodes
area: federation
governing: [docs/guides/team-memory.md, docs/guides/memory-grants.md, docs/design/agent-runtime.md]
adrs: [D07, D16]
sources:
  - crates/stratum-controller/src/memory/mod.rs
  - crates/stratum-controller/src/memory/answer.rs
  - crates/stratum-controller/src/memory/remote.rs
  - crates/stratum-controller/src/memory/rate.rs
  - crates/stratum-controller/src/memory/sidecar.rs
  - crates/stratum-controller/src/memory/tally.rs
  - crates/stratum-controller/src/api/memory.rs
  - docs/guides/memory-grants.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

A member of one node can be allowed to read part of another member's memory on a peer node. The granting node's controller is the only enforcement point (`crates/stratum-controller/src/memory/mod.rs:1`). A grant is a row the grantor makes with their own signed request. A federated request is checked against it step by step and answered from a read-only grant socket that cannot write, cannot read an unnamed namespace and bounds its own output. On the asking node a separate module matches an inbound answer to the member's pending request.

This topic follows the code in `memory/` and `api/memory.rs`. How the request and answer travel as NIP-59 wraps, the peer trust list, and the inbox loop that calls `admit` belong to FD-02, which is held. Where this topic needs them it states the fact and marks the gap. D07 sets the federation boundary and D16 the memory sidecar; the numbered steps in this topic are the ones the code's own header table names (`crates/stratum-controller/src/memory/answer.rs:1`).

## For the business

A team member can let a colleague on a partner node search a named part of their notes, for a limited time, and can withdraw that permission at any moment. Both sides must have agreed to work together beforehand. The partner node cannot browse anything not named in the permission, cannot change anything, and cannot tell why a request was refused when it asked for something that does not exist, was not granted or is not available.

The answer to a question is held briefly in readable form on the asking node, until the member reads it or about ten minutes pass, then it is deleted. A refusal does not reveal anything about the other member beyond what the asker could already see.

## FD-03.1 Ask and answer

```mermaid
sequenceDiagram
    autonumber
    participant MB as member on asking node
    participant AN as asking controller<br/>crates/stratum-controller/src/api/memory.rs:303
    participant FD as federation transport, FD-02
    participant GN as granting controller<br/>crates/stratum-controller/src/memory/answer.rs:110
    participant GS as grant socket<br/>crates/stratum-controller/src/memory/sidecar.rs:191
    participant RM as accept_answer<br/>crates/stratum-controller/src/memory/remote.rs:35
    MB->>AN: POST memory remote, signed, with an inner request (api/memory.rs:246)
    AN->>AN: egress on, peer askable, inner signer is the member, 30 a minute (api/memory.rs:292)
    AN->>FD: wrap_federation, rumor id, queue pending row (api/memory.rs:333)
    AN-->>MB: 202 with the rumor id
    FD->>GN: request rumor from a trusted peer
    GN->>GN: peer rate, egress, peer allows the answer kind (memory/answer.rs:119)
    GN->>GN: envelope, NIP-98 over the body, node and peer binding (memory/answer.rs:230)
    GN->>GN: live grant, replay table, grantor active, namespace, 30 reads (memory/answer.rs:277)
    GN->>GS: search or retrieve in the granted namespace (memory/sidecar.rs:243)
    GS-->>GN: bounded rows
    GN->>GN: grant checked again as the answer is queued (memory/answer.rs:471)
    GN->>FD: answer rumor, status ok or a refusal status
    FD->>RM: answer rumor from the peer
    RM->>RM: names a pending request sent to this peer, within the window (memory/remote.rs:54)
    MB->>AN: GET memory remote by rumor id
    AN-->>MB: pending, answered once and deleted, or expired (api/memory.rs:366)
```

**What it shows.** The asker's own controller checks that the member may ask and that the peer is trusted in both directions for the request and answer kinds. It queues a wrapped request and records a pending row. The granting controller runs the checks in the order of its header table, reads through the member's grant socket and queues the answer, after checking the grant again. The asking node accepts the answer only if it names a pending request that was sent to the node that answered.

**Why it is this way.** The granting node is the single enforcement point, so the asker's checks are about cost and routing, not authority. The inner signature need only name the asking member, because the granting node verifies it, and a member who holds another's signed request cannot have it carried (`crates/stratum-controller/src/api/memory.rs:286`).

**Invariant:** the executed-request table takes a request only after a grant naming this signer is found, so a peer cannot fill it with keys of its own (`crates/stratum-controller/src/memory/answer.rs:288`).

**Open:** which component calls `admit` for each inbound request, and what the inbox does before it, is outside this topic's sources (the header says steps 1 to 3 happen in `commit_federation_inbox`, `crates/stratum-controller/src/memory/answer.rs:5`).

## FD-03.2 Grant model

```mermaid
classDiagram
    class MemoryGrant {
        grant id as the signed request event id
        grantor, the member whose memory is read
        peer, the granting node's trusted peer
        grantee, the member who may ask
        namespaces, a named list
        expires at
        authorization, the stored signed header
    }
    class RemoteRequest {
        node, peer, operation id
        envelope with inner authorization
        rumor id once queued
    }
    class MemoryAnswer {
        status ok, refused, busy, unavailable, stale
        truncated flag
        results, bounded
    }
    MemoryGrant "1" --> "many" RemoteRequest : authorises reads for
    RemoteRequest "1" --> "1" MemoryAnswer : is answered by
    note for MemoryGrant "NewMemoryGrant fields<br/>crates/stratum-controller/src/api/memory.rs:141<br/>creation needs a grant directory<br/>crates/stratum-controller/src/api/memory.rs:123"
    note for RemoteRequest "ask_remote queues it<br/>crates/stratum-controller/src/api/memory.rs:303"
    note for MemoryAnswer "fit_memory_answer bounds it<br/>crates/stratum-controller/src/memory/answer.rs:446"
```

**What it shows.** A grant ties a grantor, a peer node and a grantee to a list of namespaces and an expiry. The grant is created by the grantor's own signed request and the signed text is stored with it (`crates/stratum-controller/src/api/memory.rs:141`). A remote request carries the asker's inner signed request, and an answer is a status, a truncation flag and bounded results.

**Why it is this way.** Revocation only removes access, so any member state may revoke (`crates/stratum-controller/src/api/memory.rs:108`), while creating needs an active member and a configured grant directory. Without `--memory-grant-dir` grant creation is refused and every federated read answers `unavailable` (`crates/stratum-controller/src/memory/mod.rs:11`).

**Invariant:** creating a grant needs an active member and a configured grant directory, while revoking needs only a member in any state, because revoking only removes access (`crates/stratum-controller/src/api/memory.rs:123`, `crates/stratum-controller/src/api/memory.rs:108`).

## FD-03.3 Rate and tally

```mermaid
flowchart TB
    R["request rumor from a peer"] --> P{"peer under 120 a minute?<br/>crates/stratum-controller/src/memory/rate.rs:18"}
    P -->|no| DR["dropped unanswered, counted in the log<br/>crates/stratum-controller/src/memory/answer.rs:119"]
    P -->|yes| E{"egress on, peer trusted, outbound, answer kind?<br/>crates/stratum-controller/src/memory/answer.rs:125"}
    E -->|no| T1["tally_refusal, one aggregated record a minute<br/>crates/stratum-controller/src/memory/answer.rs:158"]
    E -->|yes| V["envelope, signature, binding, grant lookup"]
    V -->|"fail before a grant is known"| T1
    V --> G{"grant under 30 reads a minute?<br/>crates/stratum-controller/src/memory/rate.rs:22"}
    G -->|no| BS["answer busy, audited<br/>crates/stratum-controller/src/memory/answer.rs:310"]
    G -->|yes| S{"slot free? 2 per grantor, 4 on the node<br/>crates/stratum-controller/src/memory/sidecar.rs:199"}
    S -->|no| UN["answer unavailable"]
    S -->|yes| RD["read, 10 s deadline<br/>crates/stratum-controller/src/memory/sidecar.rs:51"]
    T1 --> W["count per peer and reason<br/>crates/stratum-controller/src/memory/tally.rs:75"]
    W --> F["first refusal after a quiet minute written at once,<br/>the rest on the next refusal or the prune<br/>crates/stratum-controller/src/memory/tally.rs:96"]
    M["member asking: 30 a minute<br/>crates/stratum-controller/src/memory/rate.rs:25"]
```

**What it shows.** Four limits, in memory and lost on restart: 120 requests a minute per peer, 30 reads a minute per grant, 30 requests a minute per asking member, and concurrent reads of two per grantor and four per node. A refusal before any grant is identified carries nothing authenticated beyond the peer, so it is counted and written as at most one aggregated record per peer per minute (`crates/stratum-controller/src/memory/tally.rs:22`). The memory prune runs every minute and writes the counts of a peer that stopped (`crates/stratum-controller/src/memory/mod.rs:38`).

**Why it is this way.** Writing one hash-chained audit row per hostile request would let a trusted peer fill the audit log, so the tally bounds the rows to one per peer per minute (header of `crates/stratum-controller/src/memory/tally.rs:1`). The peer rate is counted before the egress check, so a flood writes nothing past its rate even when the node cannot answer (`crates/stratum-controller/src/memory/answer.rs:119`).

**Invariant:** a rate-limit refusal is not itself counted against the key, so a refused burst cannot lock a key out longer than its window (`crates/stratum-controller/src/memory/rate.rs:51`).

**Debt:** the sweep keeps rate-limit maps bounded only once they reach 1024 keys, so below that every distinct key is held for the process lifetime (`crates/stratum-controller/src/memory/rate.rs:30`).

## FD-03.4 Where answers are kept

```mermaid
flowchart TB
    A["answer rumor arrives<br/>crates/stratum-controller/src/memory/remote.rs:35"] --> N{"first e tag is a 64-hex request id?<br/>crates/stratum-controller/src/memory/remote.rs:21"}
    N -->|no| X["dropped, counted<br/>crates/stratum-controller/src/memory/remote.rs:63"]
    N -->|yes| J{"content parses as a MemoryAnswer?"}
    J -->|no| X
    J -->|yes| S{"record_memory_remote_answer: pending, same peer, in the window<br/>crates/stratum-controller/src/memory/remote.rs:54"}
    S -->|no| X
    S -->|yes| ST["answer stored in plaintext against the member's row<br/>docs/guides/memory-grants.md:13"]
    ST --> RD["member reads status: row deleted at once, 404 if older than the answer window<br/>crates/stratum-controller/src/api/memory.rs:380"]
    ST --> PR["not read: hidden at ten minutes, deleted by the minute prune<br/>crates/stratum-controller/src/memory/mod.rs:38"]
    PD["pending beyond the window reads expired<br/>crates/stratum-controller/src/api/memory.rs:393"]
```

**What it shows.** An answer is stored on the asking node only if it names a pending request that this peer was sent, parses as an answer and arrives within the pending window. It stays in the node's database in readable form until the member reads it, which deletes it, or until it expires.

**Why it is this way.** An answer is a federated message from a peer, and the member reads it by polling their own node. The plaintext note says answers are unencrypted at rest on the asking node (`docs/guides/memory-grants.md:13`).

**Debt:** the status route deletes an answered row before it checks the age and parses the stored text, so a stored answer that fails to parse is deleted and the member sees an internal error (`crates/stratum-controller/src/api/memory.rs:380`, `crates/stratum-controller/src/api/memory.rs:390`).

**Open:** nothing in these sources states how a member who misses the ten-minute window learns the answer existed beyond a 404 on the status route (`crates/stratum-controller/src/api/memory.rs:382`).

## FD-03.5 Remote refusal cases

```mermaid
flowchart TB
    S["checks in order, first failure decides<br/>crates/stratum-controller/src/memory/answer.rs:265"]
    S --> A["steps 4, 6 to 8: not asked, envelope, signature, binding<br/>refused or stale, counted only"]
    S --> B["step 9: no live grant for this peer and signer<br/>refused, counted only<br/>crates/stratum-controller/src/memory/answer.rs:277"]
    S --> C["step 10: request already executed<br/>nothing sent, audited<br/>crates/stratum-controller/src/memory/answer.rs:290"]
    S --> D["step 11: grantor not active<br/>refused, audited, reason grantor_state<br/>crates/stratum-controller/src/memory/answer.rs:297"]
    S --> E["step 12: namespace not granted<br/>refused, audited, reason namespace<br/>crates/stratum-controller/src/memory/answer.rs:306"]
    S --> F["step 13: grant over 30 reads a minute<br/>busy<br/>crates/stratum-controller/src/memory/answer.rs:310"]
    S --> G["step 14: read fails or times out<br/>unavailable, reason local only<br/>crates/stratum-controller/src/memory/answer.rs:432"]
    S --> H["step 15: grant gone while reading<br/>refused, reason grant_gone<br/>crates/stratum-controller/src/memory/answer.rs:481"]
    B -.-> SAME["same bytes for unknown member, missing grant, ungranted namespace<br/>crates/stratum-controller/src/memory/answer.rs:27"]
    D -.-> SAME
    E -.-> SAME
```

**What it shows.** Each refusal has a status the asker sees and a reason only the granting node keeps. Refusals before a grant is identified are counted. Later ones are audited as their own record with the grant's principals and never contain the query, key or content.

**Why it is this way.** The asker must not learn which of three conditions held, so unknown member, missing grant and ungranted namespace all return the same status and the same bytes (`crates/stratum-controller/src/memory/answer.rs:27`).

**Invariant:** steps 9, 11 and 12 send the same bytes while the local records differ: step 9 is a counted unverified verdict and steps 11 and 12 are audited answers with their own reasons (`crates/stratum-controller/src/memory/answer.rs:277`, `crates/stratum-controller/src/memory/answer.rs:297`, `crates/stratum-controller/src/memory/answer.rs:306`).
