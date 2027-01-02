---
id: FD-02
title: Federation in the node
area: federation
governing: [docs/design/ADR.md, docs/design/PRD.md, docs/expectations/step-4e.md]
adrs: [D07]
sources:
  - docs/design/ADR.md
  - crates/stratum-node-core/src/federation.rs
  - crates/stratum-node-core/src/lan.rs
  - crates/stratum-node-config/src/schema.rs
  - crates/stratum-controller/src/boot.rs
  - crates/stratum-controller/src/federation.rs
  - crates/stratum-controller/src/api/federation.rs
  - crates/stratum-store/src/federation.rs
  - crates/stratum-store/src/audit.rs
  - crates/stratum-signer/src/custody.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

This topic maps what the controller does with federation: the peer list that the administrator keeps, the durable outbox and inbox, the worker that publishes and subscribes, and the NIP-59 envelope that carries each message. D07 fixes the scope: federation is node to node only in this release, the wire profile is NIP-59 gift wrap, outbound wraps are sealed by the node key, the signer performs the unwrap, and trust is checked before an inbox item is committed (`docs/design/ADR.md:31`).

It covers the peer policy states, the send and receive paths, the envelope layers, how a message is accepted at most once, what changes when a peer is withdrawn, and the boundary of what federation can carry. The relay transport and its TLS settings are FD-01. Shared memory carried over this channel is FD-03. Telemetry is FD-04. The `lan.rs` file listed against this topic in the plan is not used: it defines address classes for approved egress, not federation (`crates/stratum-node-core/src/lan.rs:1-3`).

## For the business

Two nodes that trust each other can exchange small messages through a shared relay. The administrator of each node introduces the other node by its identity and the relay address, says which direction messages may flow and which kinds of message are allowed, and can withdraw that trust at any time. Each message is sealed so that only the receiving node can open it, and the relay sees only that something is addressed to that node. A message is accepted once however many times the relay repeats it, and anything older than six days is ignored. Withdrawing a peer stops everything at once: nothing more is sent, nothing more is accepted, and any memory-sharing grants made to that peer are cancelled and do not come back if the peer is trusted again.

## FD-02.1 Peer policy states

```mermaid
stateDiagram-v2
    [*] --> Trusted: administrator adds the peer, wss relay, non-empty kinds (stratum-store/src/federation.rs:431-448)
    Trusted --> Trusted: add again, relay, directions and kinds replaced (stratum-store/src/federation.rs:440-448)
    Trusted --> Withdrawn: administrator withdraws, memory grants revoked in the same transaction (stratum-store/src/federation.rs:522-551)
    Withdrawn --> Trusted: add again, state set back to trusted (stratum-store/src/federation.rs:447)
    Withdrawn --> Withdrawn: withdraw again is refused as already withdrawn (stratum-store/src/federation.rs:519-521)
```

**What it shows.** A peer row has two states, `trusted` and `withdrawn`, and a direction (`inbound`, `outbound` or `both`) and a list of allowed message kinds (`crates/stratum-node-core/src/federation.rs:67-80`, `crates/stratum-node-core/src/federation.rs:128-136`). There is no way to delete a peer: adding a peer that exists replaces its relay, direction and kinds and sets it back to `trusted` in the same statement (`crates/stratum-store/src/federation.rs:440-448`). The relay address must start with `wss://`, be at most 256 bytes after the prefix, contain no control or space characters and carry no user information (`crates/stratum-node-core/src/federation.rs:188-203`). The route refuses a node adding itself, and fills `allowed_kinds` with the default kind 14 when the request leaves it empty (`crates/stratum-controller/src/api/federation.rs:139-148`); the store itself refuses an empty list (`crates/stratum-store/src/federation.rs:435-437`).

**Why it is this way.** D07 keeps trust dynamic so that a runtime withdrawal is possible, and rejects an inherited build-baked allow-list for that reason (`docs/design/ADR.md:31`). Each change is an administrator-signed request bound to this node's identity, so a peer introduction cannot be replayed across nodes (`crates/stratum-node-core/src/federation.rs:253-259`), and each is one transaction with the replay check, the administrator check, the write and an audit record (`crates/stratum-store/src/federation.rs:423-431`, `crates/stratum-store/src/federation.rs:463-469`). A peer holds at most 16 allowed kinds (`crates/stratum-node-core/src/federation.rs:66-67`).

**Invariant:** withdrawal revokes every live memory grant that names the peer in the same transaction, so trusting the peer again restores none of them (`crates/stratum-store/src/federation.rs:539-551`).

**Drift:** D07 says to keep peer policy dynamic in `stratum.toml` (`docs/design/ADR.md:31`), but the peer list is held in the SQLite `federation_peer` table and changed through the loopback API; the configuration schema carries only the one switch `federation.egress_enabled` (`crates/stratum-store/src/federation.rs:440-448`, `crates/stratum-node-config/src/schema.rs:557-565`).

## FD-02.2 Send and receive

```mermaid
sequenceDiagram
    participant A as Administrator
    participant C as Controller route
    participant G as Signer
    participant S as Store
    participant W as Worker
    participant R as Relay
    participant P as Peer node
    A->>C: POST federation messages, signed (stratum-controller/src/api/federation.rs:304)
    C->>C: content fits, egress on, peer trusted, direction and kind allowed (stratum-controller/src/api/federation.rs:313-338)
    C->>G: wrap_federation without the core lock (stratum-controller/src/api/federation.rs:347-359)
    G-->>C: rumor id and gift wrap
    C->>S: queue_federation_message, replay check, audit (stratum-store/src/federation.rs:567-636)
    C-->>A: 202 queued
    W->>S: due outbox rows for trusted outbound peers, 32 at a time (stratum-store/src/federation.rs:683-701)
    W->>R: publish over TLS, wait for NIP-20 OK (stratum-controller/src/federation.rs:559-561)
    R-->>W: OK
    W->>S: mark published, audit delivered (stratum-store/src/federation.rs:719-753)
    R->>P: peer's subscription delivers the wrap
    P->>P: refuse outside the replay window (stratum-controller/src/federation.rs:795)
    P->>G: unwrap_federation, held while the signer is unavailable (stratum-controller/src/federation.rs:776-799)
    G-->>P: sender and rumor
    P->>S: commit_federation_inbox, trust checks, dedupe (stratum-store/src/federation.rs:811-886)
    P->>P: dispatch by kind, memory request or answer (stratum-controller/src/federation.rs:861-866)
    Note over P,S: where both nodes allow kind 24512
    P->>R: delivery receipt naming the rumor id (stratum-controller/src/federation.rs, queue_due_receipts)
    R->>W: the sender's subscription delivers the receipt
    W->>S: committed, for the peer it was sent to only, audit committed (stratum-store/src/receipt.rs, accept_federation_receipt)
```

**What it shows.** The whole path of one administrator message, from the loopback route to the peer's inbox. The route checks the content size, that federation egress is on, and that the peer is trusted for outbound delivery of this kind, then asks the signer to wrap without holding the core lock (`crates/stratum-controller/src/api/federation.rs:313-345`). The store repeats the peer check inside the queueing transaction, so a withdrawal between the route's check and the write is caught (`crates/stratum-store/src/federation.rs:585-591`). The worker polls every two seconds or when woken, reads rows that are `queued`, due, and belong to a peer that is still trusted for outbound (`crates/stratum-controller/src/federation.rs:54`, `crates/stratum-store/src/federation.rs:696-701`).

**Why it is this way.** Persisting the signed wrap before sending means a crash or a relay outage loses nothing: the worker retries with a backoff of 1, 2, 4, 8, 16 and then 30 seconds (`crates/stratum-controller/src/federation.rs:506-509`). A message is `published` when the relay answers NIP-20 `OK true`, and the same transaction writes a `federation.message_delivered` audit record (`crates/stratum-controller/src/federation.rs:562-577`, `crates/stratum-store/src/federation.rs:726-752`). The node's own answer to a memory request is queued by a second function that makes the same peer checks without an administrator signature, because the node itself sends it (`crates/stratum-store/src/federation.rs:639-654`). While federation egress is off or the node is held after a restore, no outbound connection is opened and open subscriptions are stopped (`crates/stratum-controller/src/federation.rs:642-652`, `crates/stratum-controller/src/boot.rs:153-155`).

**Invariant:** an outbound message is bound to its rumor identifier; queueing a second message with the same rumor identifier is refused as `DuplicateOutbox` (`crates/stratum-store/src/federation.rs:592-601`).

**Invariant:** `published` means the peer's relay took the message, and `committed` that the peer's node said, under its own key, that it holds it. Only a receipt from the node the message was sent to makes that change, and only once (since 2 January 2027; `crates/stratum-store/src/receipt.rs`, `accept_federation_receipt`). A peer without receipts leaves the message `published`, which is then its final state. The contract is [delivery receipts](../../expectations/federation-receipts.md).

**Debt:** a failing publish never ends by itself: it only updates `last_error` and `next_retry_at` on a row that stays `queued`, so a message to a trusted peer that never accepts it is retried every 30 seconds indefinitely, and a queued message is never pruned. The one writer of the state `failed` is the cancellation at a peer's withdrawal (since 2 January 2027; `crates/stratum-store/src/federation.rs`, `cancel_queued`).

## FD-02.3 Envelope layers

```mermaid
flowchart TB
    CT["content, at most 4096 bytes as escaped in the rumor<br/>crates/stratum-node-core/src/federation.rs:21-25"]
    RM["rumor: id is SHA-256 over the canonical NIP-01 array, pubkey is the sending node, kind 14 by default<br/>crates/stratum-node-core/src/federation.rs:228-238"]
    SL["seal kind 13: rumor encrypted with NIP-44 to the peer, signed by the node key<br/>crates/stratum-signer/src/custody.rs:1054-1064"]
    GW["gift wrap kind 1059: seal encrypted with NIP-44 to the peer, signed by a fresh ephemeral key, p tag names the peer<br/>crates/stratum-signer/src/custody.rs:1067-1079"]
    TLS["relay connection over TLS 1.3, publish and wait for NIP-20 OK<br/>crates/stratum-controller/src/federation.rs:2-3"]
    CT --> RM --> SL --> GW --> TLS
    UW["unwrap: kind 1059, addressed to this node, decrypt wrap, check seal kind 13, decrypt seal<br/>crates/stratum-signer/src/custody.rs:1099-1131"]
    CH["rumor pubkey must equal the seal author and the rumor id must recompute<br/>crates/stratum-signer/src/custody.rs:1132-1134"]
    SD["sender is the seal author, the only identity the store trusts<br/>crates/stratum-signer/src/custody.rs:1136-1139"]
    TLS --> UW --> CH --> SD
```

**What it shows.** The three nested layers of one message and the checks that undo them. The sender's node key signs only the seal; the outer wrap is signed by a key made for that one message, so the relay sees an event from a stranger addressed to the peer (`crates/stratum-signer/src/custody.rs:1012-1014`). The receiving signer checks the kind, that the `p` tag names this node, decrypts twice, and requires the rumor's author to equal the seal's author and the rumor's identifier to recompute (`crates/stratum-signer/src/custody.rs:1099-1134`). Only then is the sender known, and the sender is the seal's author (`crates/stratum-signer/src/custody.rs:1136-1139`).

**Why it is this way.** The content limit is measured as it sits in the rumor, escaped, because a raw 4,096 bytes of quotes or control characters grows past the signer's 16 KiB request limit once sealed and wrapped, and the receiving signer would refuse to open it (`crates/stratum-node-core/src/federation.rs:21-35`). The route and the signer apply the same measure (`crates/stratum-controller/src/api/federation.rs:313-318`, `crates/stratum-signer/src/custody.rs:1028-1034`). The rumor identifier is stable across re-wrapping, which is why D07 keys the inbox by it and not by the outer event identifier (`docs/design/ADR.md:31`, `crates/stratum-store/src/federation.rs:845-847`).

**Invariant:** the seal and the wrap are both signed events, but trust is not decided in the signer: it returns the sender and the rumor, and the controller's store decides whether that sender is a trusted peer (`crates/stratum-signer/src/custody.rs:1136-1139`, `crates/stratum-store/src/federation.rs:817-824`).

**Open:** the seal and the wrap are created with the signer's current clock (`crates/stratum-signer/src/custody.rs:1063`, `crates/stratum-signer/src/custody.rs:1076`), not a randomised time; the cited files do not say whether that is deliberate, and the relay sees the true publication time of every message.

## FD-02.4 Replay once

```mermaid
sequenceDiagram
    participant R as Relay
    participant N as Node worker
    participant G as Signer
    participant S as Store
    R->>N: wrap, again on every reconnect (stratum-controller/src/federation.rs:9-11)
    N->>N: held after a restore, dropped, nothing written (stratum-controller/src/federation.rs:765-775)
    N->>N: created_at older than 6 days or more than 10 minutes ahead, refused unread (stratum-controller/src/federation.rs:389-392)
    N->>G: unwrap, retried while the signer is down, dropped after bounded tries if only this wrap fails (stratum-controller/src/federation.rs:776-799)
    G-->>N: sender and rumor
    N->>S: commit_federation_inbox
    S->>S: INSERT OR IGNORE on sender, recipient, rumor id (stratum-store/src/federation.rs:844-858)
    alt first sight
        S-->>N: Committed, audit federation.message_received
    else seen
        S-->>N: Duplicate, counted and logged at most every 10 minutes (stratum-controller/src/federation.rs:131-133)
    end
    N->>S: hourly prune of rows older than 7 days, 500 a batch (stratum-controller/src/federation.rs:407-436)
```

**What it shows.** How a message is acted on once although the relay repeats it. Deduplication rests on the stored row keyed by sender, recipient and rumor identifier (`crates/stratum-store/src/federation.rs:844-861`). Retention is seven days and the replay window is six, so a message old enough to have been pruned is refused before it is unwrapped and cannot come back as new (`crates/stratum-controller/src/federation.rs:58-62`). Two compile-time assertions hold the arithmetic: the window is shorter than the retention, and the ten-minute future skew is shorter than the day between the two, so a message dated ahead cannot outlive its row (`crates/stratum-controller/src/federation.rs:949-951`).

**Why it is this way.** A relay replays everything it holds on every reconnect, so the node cannot rely on the relay to send each wrap once (`crates/stratum-controller/src/federation.rs:9-11`). The cost is stated: a node offline for longer than the window loses what was sent to it in that time (`crates/stratum-controller/src/federation.rs:13-14`). An unavailable signer is not a rejection: the wrap is held and the unwrap retried, and a wrap the answering signer keeps failing on is dropped after a bounded number of tries, so one bad wrap delays the ones behind it by a bounded time (`crates/stratum-controller/src/federation.rs:15-32`). The memory records of the shared-memory feature keep a request's event identifier for one hour, far past the signed request's 60-second freshness window, so a pruned request cannot run again (`crates/stratum-controller/src/federation.rs:63-66`).

**Invariant:** a wrap that reaches a node held after a restore is dropped before the signer is asked to unwrap it, and no inbox, deduplication or audit row is written, so the relay's replay after the release brings it back as new (`crates/stratum-controller/src/federation.rs:765-775`).

**Debt:** the replay window is measured from the wrap's `created_at`, which the sender sets from its own clock (`crates/stratum-signer/src/custody.rs:1076`), so a sender whose clock is more than ten minutes ahead has every message refused, and the only sign on the receiving side is a warning in the log (`crates/stratum-controller/src/federation.rs:815-823`).

## FD-02.5 Trust withdrawal

```mermaid
sequenceDiagram
    participant A as Administrator
    participant C as Controller route
    participant S as Store
    participant W as Worker
    participant R as Relay
    A->>C: POST withdraw peer, signed, body peer equals path peer (stratum-controller/src/api/federation.rs:204-222)
    C->>S: withdraw_federation_peer (stratum-controller/src/api/federation.rs:228-233)
    S->>S: replay check, administrator, peer exists, not already withdrawn (stratum-store/src/federation.rs:509-521)
    S->>S: state set to withdrawn, audit federation.peer_withdrawn (stratum-store/src/federation.rs:522-538)
    S->>S: every live memory grant for the peer revoked, same transaction (stratum-store/src/federation.rs:539-551)
    S-->>C: committed, response stored
    C->>W: wake the worker (stratum-controller/src/api/federation.rs:235)
    W->>W: desired relays recomputed, this peer's relay no longer subscribed (stratum-controller/src/federation.rs:625-631, 645-652)
    W->>R: stop that subscription (stratum-controller/src/federation.rs:654-665)
    Note over W,S: queued outbox rows for the peer became failed in the same transaction (stratum-store/src/federation.rs, cancel_queued)
    R->>W: a wrap from the withdrawn peer, if it still arrives
    W->>S: commit_federation_inbox refuses it as peer_withdrawn (stratum-store/src/federation.rs:820)
    S-->>W: Rejected, counted, one audit record per sender a minute (stratum-controller/src/federation.rs:913-919)
```

**What it shows.** Withdrawal acts at three places at once. In the store it flips the state and revokes the peer's memory grants in one transaction. In the worker it recomputes the set of relays to listen on, which holds only relays of peers that are trusted and allowed to send, and stops the subscription for the others (`crates/stratum-controller/src/federation.rs:622-631`, `crates/stratum-controller/src/federation.rs:654-665`). In the inbox check it refuses anything that still arrives from that sender (`crates/stratum-store/src/federation.rs:818-824`). The route wakes the worker so the change does not wait for the two-second poll (`crates/stratum-controller/src/api/federation.rs:235`).

**Why it is this way.** A relay may be shared by several peers, so stopping a subscription is not enough: the inbox check is the authority and runs on every commit. The refusal writes no audit record per message, because a sender that is unknown, withdrawn or not allowed needs no trust to deliver a wrap, and a record per message would let any party write the audit without limit; instead the worker counts refusals and writes one `federation.message_rejected` record per sender per minute (`crates/stratum-store/src/federation.rs:826-830`, `crates/stratum-controller/src/federation.rs:910-919`). Rejection reasons are a closed set (`unknown_peer`, `peer_withdrawn`, `direction_not_allowed`, `kind_not_allowed`, and `other`) so the tally has a bounded number of keys (`crates/stratum-controller/src/federation.rs:900-908`).

**Invariant:** the outbox read joins the peer row and requires `trusted` and an outbound direction, so a withdrawal stops sending even for messages queued before it (`crates/stratum-store/src/federation.rs:694-700`).

**Invariant:** since 2 January 2027 a withdrawal cancels what was queued for the peer, in the same transaction: each row becomes `failed` with the reason, and trusting the peer again sends none of them (`crates/stratum-store/src/federation.rs`, `cancel_queued`). The worker asks the store before each send, so a batch read before the withdrawal sends nothing more to that peer; a send already begun may still reach the relay.

## FD-02.6 The node-to-node only boundary

```mermaid
flowchart TB
    subgraph OUT["What may leave"]
        O1["only an administrator-signed message or the node's own memory answer<br/>crates/stratum-controller/src/api/federation.rs:307<br/>crates/stratum-store/src/federation.rs:639-654"]
        O2["only if federation.egress_enabled is true, default false, and the node is not held after a restore<br/>crates/stratum-node-config/src/schema.rs:557-565<br/>crates/stratum-controller/src/boot.rs:153-155"]
        O3["only to a trusted peer, outbound direction, an allowed kind, at most 4096 bytes escaped<br/>crates/stratum-controller/src/api/federation.rs:313-338"]
        O4["only to a wss relay chosen by the administrator<br/>crates/stratum-node-core/src/federation.rs:188-203"]
    end
    subgraph IN["What may arrive"]
        I1["a wrap addressed to this node's key, nothing for a tenant key<br/>crates/stratum-signer/src/custody.rs:1103-1110"]
        I2["a sender that is a trusted peer, inbound, kind allowed<br/>crates/stratum-store/src/federation.rs:818-824"]
        I3["accepted even with egress off, but not while held after a restore<br/>crates/stratum-controller/src/federation.rs:765-775"]
        I4["memory kinds acted on and stored with empty content<br/>crates/stratum-store/src/federation.rs:836-842"]
    end
    subgraph NEVER["What is not carried"]
        N1["no member or tenant key federates: the wrap is sealed by the node key only<br/>crates/stratum-signer/src/custody.rs:1055-1064"]
        N2["no peer is ever deleted, only withdrawn<br/>crates/stratum-store/src/federation.rs:522-525"]
    end
    O1 --> O2 --> O3 --> O4
    I1 --> I2 --> I3 --> I4
```

**What it shows.** Federation as a narrow channel between two administrators, not between members. What leaves is queued by the administrator or by the node's own answer to a memory request, under three gates in order: the egress switch, the peer's policy row, the size limit. What arrives must be addressed to the node's key and come from a sender the policy row trusts for that direction and kind.

**Why it is this way.** D07 says node to node only in this release, and that a wrap addressed to a tenant key is opaque to the node and is not a federation message (`docs/design/ADR.md:31`). Egress gates what the node sends and which relays it dials, not what it has been handed, so a node with egress off still takes a wrap that reaches it, while a node held after a restore takes none (`crates/stratum-controller/src/federation.rs:765-775`). A memory request or answer is acted on by the caller and never stored: the inbox row is committed with empty content, but its rumor identifier still deduplicates (`crates/stratum-store/src/federation.rs:799-806`).

**Invariant:** a wrap is accepted only if its `p` tag names this node's key, checked in the signer before any decryption (`crates/stratum-signer/src/custody.rs:1102-1110`).

**Drift:** D07 says to verify the seal signer, permitted kind, direction and local recipient before committing an inbox item (`docs/design/ADR.md:31`). The store checks the sender, direction and kind (`crates/stratum-store/src/federation.rs:818-824`) and the signer checks that the wrap is addressed to the node (`crates/stratum-signer/src/custody.rs:1103-1110`); the `recipient_member` tag was read from the rumor and stored without a check against the member list. *Closed 21 December 2026:* the store now refuses a named recipient who is not an active member, after the peer, direction and kind checks and before any write (`commit_federation_inbox` in `crates/stratum-store/src/federation.rs`).

**Open:** D07 also says a tenant recipient is delivered locally under that tenant's federation-inbox grant (`docs/design/ADR.md:31`); no grant check appears in the files cited by this topic, and the inbox listing route is administrator-only (`crates/stratum-controller/src/api/federation.rs:427`).
