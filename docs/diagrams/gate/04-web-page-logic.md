---
id: GT-04
title: The web page logic
area: gate
governing: [docs/guides/web-surface.md, docs/expectations/web-surface.md]
adrs: [D03, D10]
sources:
  - crates/stratum-web-core/src/lib.rs
  - crates/stratum-web-core/src/state.rs
  - crates/stratum-web-core/src/route.rs
  - crates/stratum-web-core/src/sign.rs
  - crates/stratum-web-core/src/api.rs
  - crates/stratum-web-core/src/listing.rs
  - crates/stratum-web-core/src/join.rs
  - crates/stratum-web-core/src/profile.rs
  - crates/stratum-web-core/src/tenant.rs
  - crates/stratum-node-core/src/profile.rs
  - crates/stratum-web-core/src/files.rs
  - crates/stratum-web-core/src/failure.rs
  - crates/stratum-web-core/src/format.rs
  - crates/stratum-gate/src/handler.rs
  - docs/crates/stratum-gate.md
verified_commit: 131594a05271fee5127352597ceefc3213fb4328
---
## For developers

`stratum-web-core` is the front page's brain with no browser in it. It maps a URL fragment to a screen, decides what each request is and exactly what is signed for it, checks the event a signing extension hands back, interprets each node answer and moves a `Model` forward one `Msg` at a time. It returns `Effect`s, which the view crate performs (GT-05). Time and randomness are passed in as an `Env`, so every decision is testable natively (`crates/stratum-web-core/src/lib.rs`).

The plan's source list omitted `state.rs`, where the model, the messages and `update` live, so it is added here. Two gate lines are cited to compare a statement in the gate's record with the content type the gate actually serves.

Not covered: the exact request shapes in `api.rs`, `tenant.rs` and `files.rs`, and the view's drawing of the model.

## For the business

The page a member sees in a browser follows a fixed, small set of rules. It never holds a member's secret key. Every action that changes something is sent to the member's signing extension first, and the page checks that the extension signed exactly what the page asked for before anything leaves the browser. When the node refuses something, the page turns the node's answer into a plain sentence about what to do next.

Joining a node with an invitation is a staged process the page walks through: redeem the invitation, wait for the node to set the member up, publish a public profile card, confirm. If the browser is closed halfway, the page resumes the wait only after the member asks it to.

## GT-04.1 Model and message loop

```mermaid
flowchart TB
    V["view layer, GT-05<br/>turns events into Msg"]
    U["update model, msg, env<br/>crates/stratum-web-core/src/state.rs:864"]
    A["apply: one arm per Msg<br/>crates/stratum-web-core/src/state.rs:875"]
    R["respond: one arm per Tag<br/>crates/stratum-web-core/src/state.rs:1626"]
    P["planned: stamp each Send with the current key<br/>crates/stratum-web-core/src/state.rs:655"]
    M["Model changes in place"]
    E["Vec of Effect<br/>crates/stratum-web-core/src/state.rs:560"]
    X["view performs effects: Send, After, SetRoute, Copy"]
    V -->|"Msg"| U --> A
    A -->|"Msg.Response tag, result"| R
    A --> M
    R --> M
    A --> P
    R --> P
    P --> E --> X
    X -->|"reply or timer becomes Msg"| V
```

**What it shows.** Every state change is `update`: a message goes in, the model changes and a list of effects comes out. A network reply is itself a message, `Response(Tag, Result)`, routed by tag to a handler (`crates/stratum-web-core/src/state.rs:980`). Every effect passes through `planned`, so no request leaves the core without the key the page is using at that moment (`crates/stratum-web-core/src/state.rs:660`).

**Why it is this way.** The page's behaviour is a table (`#[expect]` on `apply` says "one arm per message", `crates/stratum-web-core/src/state.rs:872`), which keeps the logic pure and lets the view stay thin. D10 and D03 govern the surface (`docs/guides/web-surface.md`).

**Invariant:** a signed request planned while no key is held carries none, and the view refuses it unsigned (`crates/stratum-web-core/src/state.rs:653`).

## GT-04.2 Route map

```mermaid
flowchart TB
    F["URL fragment"] --> S["strip hash, then leading slash<br/>crates/stratum-web-core/src/route.rs:38"]
    S --> H{"first segment"}
    H -->|"profile, nothing after"| P["Route.Profile"]
    H -->|"apps, nothing after"| A["Route.Apps"]
    H -->|"join"| J["Route.Join, token if one follows<br/>crates/stratum-web-core/src/route.rs:45"]
    H -->|"pod"| C{"container check<br/>crates/stratum-web-core/src/route.rs:65"}
    C -->|"every segment non-empty, not dot or dot-dot,<br/>only letters digits dash dot underscore tilde"| PP["Route.Pod, trailing slash added"]
    C -->|"anything else"| ROOT["Route.Pod root"]
    H -->|"unknown"| ROOT
    J --> T["enter: token moved into state,<br/>address replaced by plain join<br/>crates/stratum-web-core/src/state.rs:744"]
```

**What it shows.** The fragment names one of four screens. A hostile or unrecognised fragment selects the pod root and nothing else, so a crafted link cannot name a path outside the member's own container. An invitation token in `#/join/<token>` is moved into the model and the address is replaced so the token does not stay in the address bar or history.

**Why it is this way.** The page is one origin with member-supplied bytes beside it (GT-01), so the fragment is treated as untrusted input. The pod screen asks only for the member's own container (`crates/stratum-web-core/src/state.rs:667`).

**Invariant:** `.` and `..` segments are refused in the fragment, so a pod route cannot climb out of the owner's container (`crates/stratum-web-core/src/route.rs:73`).

## GT-04.3 Sign authorisation

```mermaid
sequenceDiagram
    autonumber
    participant MD as Model update<br/>crates/stratum-web-core/src/state.rs:864
    participant TP as EventTemplate.for_request<br/>crates/stratum-web-core/src/sign.rs:59
    participant EX as signing extension, outside this crate
    participant AU as authorise<br/>crates/stratum-web-core/src/sign.rs:173
    participant GA as gate, GT-01
    MD->>TP: method, url, payload digest, created_at, 16 random bytes
    Note over TP: tags u, method, payload only when there is a body, nonce (sign.rs:65)
    TP->>EX: template as JSON, extension signs
    EX-->>AU: signed event JSON
    AU->>AU: keep exactly seven members, id pubkey created_at kind tags content sig (sign.rs:141)
    AU->>AU: parse and verify via SignedEvent.from_json (sign.rs:187)
    AU->>AU: kind, created_at, tags and content must equal the template (sign.rs:189)
    AU->>AU: author must be the key the page expected (sign.rs:116)
    AU-->>MD: header Nostr plus base64 of the event (sign.rs:209)
    MD->>GA: request with Authorization header
    Note over AU: INVARIANT: an extension that changes anything it was asked to sign, or signs with another key, yields no header (sign.rs:189)
```

**What it shows.** The page builds the event it wants signed, the extension signs it and `authorise` checks the result before it becomes an `Authorization` header. Unknown members are dropped, the template's kind, time, tags and content must match, and the signer must be the expected key.

**Why it is this way.** The extension is outside the page's control, and the gate and pod server each verify the signature again, so the page's own check exists to avoid sending anything the member did not intend and to give a precise message (`SignedEventProblem`, `crates/stratum-web-core/src/sign.rs:131`).

**Open:** the sources do not state who is responsible when the extension signs with a different key between the key question and the signing request, beyond the refusal text returned (`crates/stratum-web-core/src/state.rs:40`).

## GT-04.4 Join flow

```mermaid
sequenceDiagram
    autonumber
    participant MB as member
    participant MD as Model<br/>crates/stratum-web-core/src/state.rs:1337
    participant GA as gate admission routes
    MB->>MD: Msg.JoinStart with invitation text
    MD->>MD: needs Session.NotMember and a readable notice (state.rs:1342)
    MD->>GA: Tag.Redeem with AdmissionClaim (state.rs:1355)
    GA-->>MD: operation, state Reserved
    loop at most 5 times, delays 1, 2, 4, 8, 15 s
        MD->>GA: Msg.JoinPoll asks membership (state.rs:1206)
        GA-->>MD: Reserved, Provisioned or Active (state.rs:1380)
    end
    MD->>MD: after 5 polls stage Stalled, member presses check (state.rs:1382)
    GA-->>MD: Provisioned, read profile card up to 4 retries on 403 (state.rs:1394)
    MD->>GA: write card and ACL if missing, then Tag.Confirm (state.rs:1439)
    GA-->>MD: Active
    MD->>MD: Session.Member, route to pod root (state.rs:1427)
    Note over MD: Suspended and Cancelled end the flow with a message (state.rs:1404)
```

**What it shows.** Redeem, poll the operation with growing delays, publish the public card once the pod exists, confirm and land on the pod screen. The poll count and delays are constants (`crates/stratum-web-core/src/state.rs:26`, `crates/stratum-web-core/src/state.rs:29`). A 403 while the pod's access rules are still propagating is retried a few times before the card step fails (`crates/stratum-web-core/src/state.rs:1515`).

**Why it is this way.** Admission is a two-step operation on the node (D03), and the page resumes a pending join only when the member presses resume: `resume_join` requires `resume_asked`, so nothing is signed by itself after a reload (`crates/stratum-web-core/src/state.rs:791`).

**Invariant:** the invitation is held in the model, not in the address, and an invitation being redeemed is not swapped for another (`crates/stratum-web-core/src/state.rs:744`).

## GT-04.5 Session states

```mermaid
stateDiagram-v2
    [*] --> Looking
    Looking --> SignedOut: ExtensionFound
    Looking --> NoExtension: ExtensionMissing
    NoExtension --> SignedOut: ExtensionFound
    SignedOut --> AskingKey: Connect
    AskingKey --> KeyRefused: PublicKey refused
    AskingKey --> Checking: PublicKey ok
    Checking --> Member: Active
    Checking --> Pending: Reserved or Provisioned
    Checking --> Suspended: suspended
    Checking --> NotMember: 403 or 404
    Checking --> Unknown: other failure
    NotMember --> Pending: join redeemed
    Pending --> Member: Active
    Pending --> Suspended: suspended
    KeyRefused --> AskingKey: Connect
```

**What it shows.** The session is the page's idea of who the member is: no extension, signed out, asking, checking membership, then one of member, pending, suspended, not a member or unknown. The check is a signed request for the member's own membership (`crates/stratum-web-core/src/state.rs:903`), and its reply picks the state (`crates/stratum-web-core/src/state.rs:2006`).

**Why it is this way.** The page distinguishes a refusal (403 or 404 means not a member) from an unreadable answer (Unknown, with the reason shown), so a failure of the node is not shown as a failure of the member (`crates/stratum-web-core/src/state.rs:2006`).

**Invariant:** a membership answer is accepted only if it names the key and this node's origin, otherwise the session becomes Unknown (`crates/stratum-web-core/src/join.rs:193`).

## GT-04.6 Listing and card states

```mermaid
flowchart TB
    L["container listing body"] --> LP{"Listing.parse<br/>crates/stratum-web-core/src/listing.rs:82"}
    LP -->|"not JSON"| LN["None: answer unreadable"]
    LP --> LE["entries resolved against origin and container,<br/>duplicates dropped, foreign ids counted refused<br/>crates/stratum-web-core/src/listing.rs:113"]
    LE --> LS["sorted by kind then name<br/>crates/stratum-web-core/src/listing.rs:118"]
    C["profile card reply"] --> A{"assess_card<br/>crates/stratum-web-core/src/profile.rs:80"}
    A -->|"404"| M["Missing"]
    A -->|"type not exactly application/ld+json"| X1["Conflict NotJsonLd"]
    A -->|"too large"| X2["Conflict TooLarge"]
    A -->|"equals the standard card"| ST["Standard"]
    A -->|"names the owner by strict rule"| NO["NamesOwner"]
    A -->|"otherwise"| X3["Conflict NamesSomeoneElse"]
```

**What it shows.** A listing reply is turned into entries, with anything that does not resolve to the container counted but not shown. A card reply is classified into missing, the standard card, a card that names its owner, or a conflict, which decides whether the page offers to publish or to replace.

**Why it is this way.** The page must never overwrite a card it did not write without asking, so the states separate "standard" from "names owner" and from "conflict" (`crates/stratum-web-core/src/profile.rs:98`).

**Drift:** the gate's record says the unsigned profile read is answered only for "a small Turtle document" (`docs/crates/stratum-gate.md:40`), while the gate serves and accepts `application/ld+json` and the page requires that exact type (defined as `application/ld+json` at `crates/stratum-node-core/src/profile.rs:43`; used at `crates/stratum-gate/src/handler.rs:2161`, `crates/stratum-gate/src/handler.rs:2241`, `crates/stratum-web-core/src/profile.rs:92`).

## GT-04.7 Refusal meanings

```mermaid
flowchart TB
    R["Refusal: status, code, message, retry-after, clock offset<br/>crates/stratum-web-core/src/failure.rs:27"]
    R --> D{"describe_refusal<br/>crates/stratum-web-core/src/failure.rs:214"}
    D -->|"401"| U["clock more than 60 s off: say which way and by how many minutes<br/>otherwise a 60 s signature window note<br/>crates/stratum-web-core/src/failure.rs:272"]
    D -->|"code suspended"| S["membership suspended message"]
    D -->|"invitation codes"| I["closed, refused, capacity, pod data present, workspace present"]
    D -->|"code app_forbidden"| AP["application key cannot use this page"]
    D -->|"403, 404, 409, 412, 413, 421"| O["fixed sentence plus server message"]
    D -->|"429"| T["too many requests, try again in N s<br/>crates/stratum-web-core/src/failure.rs:253"]
    D -->|"503 gate or pod unavailable, 502, 504"| N["the node is not ready, retry"]
    D -->|"anything else"| G["status and code shown"]
    W["write that lost its answer<br/>crates/stratum-web-core/src/failure.rs:172"] --> NR["not resent, reload the list"]
```

**What it shows.** Each node refusal becomes one sentence for the member, chosen by status and gate code. A write whose answer was lost is reported as possibly done and is never resent automatically. Server text is stripped of control characters and cut at 200 characters (`crates/stratum-web-core/src/failure.rs:92`).

**Why it is this way.** The messages follow the codes the gate emits (GT-01, GT-02), so a rate limit reads as "try again in N s" and a skewed clock names the direction of the skew. The 60-second signing window quoted in the text equals the replay retention (`crates/stratum-web-core/src/failure.rs:212`).

**Debt:** the 60-second window is a separate literal in the page (`crates/stratum-web-core/src/failure.rs:212`) and in the gate's replay retention (`crates/stratum-gate/src/handler.rs:27`), with nothing tying them together.
