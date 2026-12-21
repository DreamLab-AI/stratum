---
id: ND-02
title: Identity and signed requests
area: node
governing: [docs/crates/stratum-node-core.md, docs/design/ADR.md]
adrs: [D10, D14]
sources:
  - crates/stratum-node-core/src/lib.rs
  - crates/stratum-node-core/src/did.rs
  - crates/stratum-node-core/src/schnorr.rs
  - crates/stratum-node-core/src/request.rs
  - crates/stratum-node-core/src/claim.rs
  - crates/stratum-node-core/src/event.rs
  - crates/stratum-node-core/src/id.rs
  - crates/stratum-node-core/src/encoding.rs
  - crates/stratum-node-core/src/error_code.rs
  - crates/stratum-node-core/src/pod_path.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---

## For developers

`stratum-node-core` is the shared vocabulary of a node: who a principal is, what a signed HTTP request looks like, what a claimant signs to take a node, which pod paths exist and which error codes the services share. `crates/stratum-node-core/src/lib.rs:132` declares many more modules than this topic covers (admission, members, manifests, schedules, workspaces and others); this topic reads the identity and request layer only. The crate does no I/O: the clock, the request the server received, the body bytes and the policy are all arguments, so every check here is deterministic.

The signed-request profile is a strict NIP-98 verifier. Verification is a fixed sequence (header size, scheme, base64, event structure, event id and signature, kind, tags, URL, method, payload digest, time window) and each step has its own error variant, so a log line names the first check that failed without carrying request text. The verifier does not give single use: durable replay protection belongs to the caller, keyed by the event id (documented at `crates/stratum-node-core/src/request.rs:210`).

D10 makes `did:nostr` the principal for every authority relationship; D14 owns the cryptographic choices (BIP-340 Schnorr over secp256k1 here). The controller that calls these verifiers is ND-01 and ND-08; the signer that produces the signatures is ND-06.

## For the business

Every person and every machine that acts on a node is identified by a public key written as an identifier. There are no passwords and no accounts held by the node. To ask the node to do anything, a caller signs the exact request (what, where, with which content, and at what time) with their key, and the node checks that signature before it does anything. A signed request is only good for about a minute, and it cannot be re-pointed at a different address or a different action, because the address and the action are part of what was signed.

The same vocabulary is shared by the node, the official client and any third-party client, so all of them sign and check exactly the same bytes. The error names members see (suspended, archive required, rate limited and so on) come from one list, so the same words mean the same thing in every part of the product.

## ND-02.1 Type map

```mermaid
classDiagram
    class DidNostr {
        from_bytes() did.rs:47
        from_hex() did.rs:64
        from_npub() did.rs:79
    }
    class SignedEvent {
        from_json() event.rs:198
    }
    class ParsedEvent {
        from_json() event.rs:314
        verify() event.rs:360
    }
    class UnverifiedRequest {
        parse() request.rs:448
        verify() request.rs:477
    }
    class RequestPolicy {
        with_max_clock_skew() request.rs:115
    }
    class ExpectedRequest {
        new() request.rs:51
    }
    class VerifiedRequest {
        signer() request.rs:161
    }
    class ClaimBody {
        new() claim.rs:133
        check() claim.rs:198
    }
    class PodPath {
        parse() pod_path.rs:92
    }
    class ErrorCode {
        from_code() error_code.rs:506
    }
    UnverifiedRequest --> ParsedEvent
    UnverifiedRequest --> RequestPolicy
    UnverifiedRequest ..> ExpectedRequest
    UnverifiedRequest ..> VerifiedRequest
    ParsedEvent ..> SignedEvent
    ParsedEvent --> DidNostr
    ClaimBody --> DidNostr
    PodPath --> DidNostr
```

**What it shows.** The types that carry identity and request checking, and how they feed one another. A `ParsedEvent` is structure only; verification turns it into a `SignedEvent`. An `UnverifiedRequest` holds a parsed event and the policy, and produces a `VerifiedRequest` against an `ExpectedRequest`.

**Why it is this way.** The two-stage split (`parse`, then `verify`) lets a caller read the claimed author, look it up, and only then spend a signature verification (documented at `crates/stratum-node-core/src/request.rs:457`). `ParsedEvent` is `pub(crate)` (`crates/stratum-node-core/src/event.rs:302`), so a caller outside the crate cannot hold an event whose signature has not been checked.

**Invariant:** a `DidNostr` always holds a valid BIP-340 x-only point, so it can always verify a signature (`crates/stratum-node-core/src/did.rs:47`, calling `is_valid_xonly` at `crates/stratum-node-core/src/schnorr.rs:12`).

## ND-02.2 Signed request verification

```mermaid
sequenceDiagram
    participant SV as server caller
    participant UR as parse<br/>request.rs:448
    participant PE as verify<br/>event.rs:360
    participant CP as check_profile<br/>request.rs:537
    participant VR as verify<br/>request.rs:477
    SV->>UR: Authorization header and policy
    Note over UR: size limit, scheme Nostr, base64<br/>decode_header, request.rs:560
    UR->>PE: structural parse (event.rs:314)
    SV->>VR: ExpectedRequest and now
    VR->>CP: check the profile (request.rs:541)
    CP->>PE: recompute id, check BIP-340 signature (request.rs:541)
    Note over PE: IdMismatch before BadSignature,<br/>event.rs:369
    CP->>CP: kind 27235 (request.rs:542)
    CP->>CP: tags u and method exactly once (request.rs:614)
    CP->>CP: u and method equal byte for byte (request.rs:549)
    VR->>VR: payload digest against the body (request.rs:485)
    Note over VR: a body needs a payload tag,<br/>no body forbids one, request.rs:494
    VR->>VR: created_at inside the skew window (request.rs:498)
    VR-->>SV: VerifiedRequest or the first failing check
```

**What it shows.** The order of the checks in `verify_request`. The expensive signature check comes after the cheap structural ones, and the time window is checked last, so a request that is wrong in any other way never reaches it.

**Why it is this way.** The profile is stricter than NIP-98 asks: exactly one `u` and one `method` tag, `payload` mandatory when a body exists and forbidden when it does not (`crates/stratum-node-core/src/request.rs:494`). The clock window is at most 60 seconds either side and the policy refuses a wider setting (`crates/stratum-node-core/src/request.rs:115`). A caller that never sees the body, such as the gate, uses `verify_request_without_body`, which returns a `BodyUncheckedRequest` rather than a `VerifiedRequest` (`crates/stratum-node-core/src/request.rs:305`).

**Invariant:** the trusted URL comes from the caller's `ExpectedRequest`, never from the token (`crates/stratum-node-core/src/request.rs:477`).

**Open:** the verifier gives no single use, so the same header verifies again until it leaves the window; where replay is refused is the caller's business (`crates/stratum-node-core/src/request.rs:241`) and is covered by ND-08 and ND-04.

## ND-02.3 Claim body

```mermaid
flowchart TB
    NEW["ClaimBody new:<br/>version 1, nonce, node, claimant,<br/>expires_at, base_revision, config_sha256<br/>claim.rs:133"]
    BYTES["exact JSON bytes stored<br/>as the outstanding challenge<br/>claim.rs:220"]
    SIGN["claimant signs a request whose<br/>payload tag is the SHA-256 of the bytes<br/>claim.rs:231"]
    PARSE["parse: version probe, then strict shape<br/>claim.rs:157"]
    UNK["unknown fields refused<br/>claim.rs:314"]
    CHECK["check: expiry, node, claimant<br/>claim.rs:198"]
    LIMIT["check alone proves nothing about origin:<br/>the server must also match nonce,<br/>revision and digest to what it issued"]
    NEW --> BYTES --> SIGN --> PARSE
    PARSE --> UNK
    PARSE --> CHECK --> LIMIT
```

**What it shows.** The life of a bootstrap claim body. The server builds it once, stores the exact bytes and hands them out; the claimant signs a request over those bytes and returns them unchanged; the server parses and checks them.

**Why it is this way.** Nothing is re-serialised for hashing, so the bytes signed are the bytes checked. The type has no serde implementation on purpose (type documentation at `crates/stratum-node-core/src/claim.rs:44`).

**Invariant:** only version 1 parses; any other version is `UnsupportedVersion` (`crates/stratum-node-core/src/claim.rs:157`), and expiry is exclusive: `now >= expires_at` is expired (`crates/stratum-node-core/src/claim.rs:198`).

## ND-02.4 did:nostr forms

```mermaid
flowchart TB
    T["text: did:nostr: plus 64 lowercase hex<br/>did.rs:11"]
    NPUB["npub bech32, NIP-19<br/>did.rs:79"]
    HEX["64 lowercase hex<br/>did.rs:64"]
    RAW["32 bytes<br/>did.rs:47"]
    CURVE{"valid BIP-340 x-only point?<br/>schnorr.rs:12"}
    DID["DidNostr"]
    REFUSE["ParseDidError"]
    T -->|strip prefix| HEX
    NPUB -->|decode bech32| RAW
    HEX -->|decode lower hex| RAW
    RAW --> CURVE
    CURVE -- yes --> DID
    CURVE -- no --> REFUSE
    DID -->|Display and serde| T
```

**What it shows.** Three spellings of one principal: the canonical `did:nostr:<hex>` text, the bare hex, and the `npub` form. All three converge on 32 bytes and the same curve check, and the only outward form for display and serialisation is the canonical text.

**Why it is this way.** D10 adopts one canonical `did:nostr` for every authority relationship. Upper-case hex is refused, not normalised, because `decode_lower_hex` accepts lower-case only (`crates/stratum-node-core/src/encoding.rs:7`), which keeps ordering and hashing consistent with the hex text.

**Invariant:** the canonical text, serde and `Display` agree: `Serialize` writes the `Display` form and `Deserialize` parses with `FromStr` (`crates/stratum-node-core/src/did.rs:106`, `crates/stratum-node-core/src/did.rs:118`, `crates/stratum-node-core/src/did.rs:138`, `crates/stratum-node-core/src/did.rs:144`).

## ND-02.5 Error code taxonomy

```mermaid
flowchart TB
    ALL["ErrorCode ALL: 34 codes<br/>error_code.rs:432"]
    S400["400 payload_rule, secret_undeclared, secret_invalid<br/>error_code.rs:151"]
    S403["403 suspended, app_forbidden, lease_revoked,<br/>outside_grant, key_disabled, no_window, outside_pod<br/>error_code.rs:44"]
    S409["409 conflicts: archive_required, pod_data_present,<br/>workspace_*, schedule_*, member_limit, secret_stale,<br/>terms_changed and others<br/>error_code.rs:59"]
    S429["429 rate_limited<br/>error_code.rs:91"]
    S503["503 lease_starting, lease_expired, busy,<br/>pod_auth_refused, runner_unavailable, signer_unavailable<br/>error_code.rs:109"]
    LOOK["from_code: exact match over ALL<br/>error_code.rs:506"]
    OP["ASK_THE_OPERATOR closing words<br/>error_code.rs:525"]
    ALL --> S400
    ALL --> S403
    ALL --> S409
    ALL --> S429
    ALL --> S503
    ALL --> LOOK
    S409 --> OP
```

**What it shows.** The shared error codes grouped by HTTP status. The same code string means the same status wherever it is sent: by the controller, the gate, the proxy, the signer and the runner.

**Why it is this way.** One definition lets senders and readers agree without each crate keeping its own table (documentation at `crates/stratum-node-core/src/error_code.rs:8`). Lookup is exact and case-sensitive (`crates/stratum-node-core/src/error_code.rs:506`).

**Debt:** `ALL` is a hand-kept array with its length written into the type, `[Self; 34]` (`crates/stratum-node-core/src/error_code.rs:432`); a constant added without extending it compiles and is not found by `from_code`.

**Drift:** the module comment says the codes are those "Steps 3a and 3b add" (`crates/stratum-node-core/src/error_code.rs:1`), while the list now also holds secrets, schedules, member limits and terms codes (`crates/stratum-node-core/src/error_code.rs:347`, `crates/stratum-node-core/src/error_code.rs:418`).

## ND-02.6 Pod path rules

```mermaid
flowchart TB
    IN["request path text"]
    PRE{"starts with /pods/ and 64 lower hex?<br/>pod_path.rs:219"}
    NOTPOD["NotAPodPath: answered 404<br/>pod_path.rs:332"]
    KEY{"key is a valid x-only point?<br/>pod_path.rs:219"}
    CH{"every byte in A-Z a-z 0-9 - . _ ~ /?<br/>pod_path.rs:256"}
    SEG{"no dot, dot-dot or empty segment?<br/>pod_path.rs:236"}
    OK["PodPath: pods/pk/rest or pods/pk.acl<br/>pod_path.rs:92"]
    BAD["400 for a forbidden shape"]
    ACL["acl_path: beside the resource,<br/>root ACL beside the pod<br/>pod_path.rs:179"]
    IN --> PRE
    PRE -- no --> NOTPOD
    PRE -- yes --> KEY
    KEY -- no --> NOTPOD
    KEY -- yes --> CH
    CH -- no --> BAD
    CH -- yes --> SEG
    SEG -- no --> BAD
    SEG -- yes --> OK --> ACL
```

**What it shows.** How the gate's allow-list shape is decided. Anything outside `/pods/<64-hex>` is "not a pod path" and is answered as missing; inside it, a forbidden character or a dot or empty segment is a refusal of the shape.

**Why it is this way.** There is no percent-encoding: `%` is refused, so the path a caller sees is the path the pod server acts on (type documentation at `crates/stratum-node-core/src/pod_path.rs:26`). The query check is looser on purpose: `=`, `&`, `%` and `+` are allowed in a query only (`crates/stratum-node-core/src/pod_path.rs:279`).

**Invariant:** an ACL path is a non-container path ending `.acl` (`crates/stratum-node-core/src/pod_path.rs:214`), so `/pods/<pk>/` can never be mistaken for one.
