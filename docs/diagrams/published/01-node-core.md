---
id: PUB-01
title: stratum-node-core, identity, signed requests and the claim body
area: published
governing: [docs/expectations/step-1.md, docs/expectations/step-2.md, docs/design/ADR.md]
adrs: [D02, D10, D14]
sources:
  - crates/stratum-node-core/src/lib.rs
  - crates/stratum-node-core/src/did.rs
  - crates/stratum-node-core/src/id.rs
  - crates/stratum-node-core/src/event.rs
  - crates/stratum-node-core/src/secret.rs
  - crates/stratum-node-core/src/schnorr.rs
  - crates/stratum-node-core/src/request.rs
  - crates/stratum-node-core/src/claim.rs
  - crates/stratum-node-core/src/pod_path.rs
  - crates/stratum-node-core/src/admission.rs
  - crates/stratum-node-core/Cargo.toml
  - docs/expectations/step-1.md
  - docs/expectations/step-2.md
  - docs/design/ADR.md
verified_commit: ac0750dff26258985cff322e888502238b845356
---
## For developers

`stratum-node-core` is the zero-I/O vocabulary every other Stratum crate speaks: the `did:nostr` principal, the typed identifiers, NIP-01 events, the signed-request profile (a stricter NIP-98) and the bootstrap claim body. The controller verifies with it and the CLI signs with it, so both sides agree byte for byte (`crates/stratum-node-core/src/lib.rs:6`). It is published to crates.io, and the contract fixes its scope as "no I/O, no clock" (`docs/expectations/step-1.md:19`): time, the expected method and URL, the body bytes, the policy and even BIP-340 auxiliary randomness are parameters (`crates/stratum-node-core/src/lib.rs:40`).

Step 2 adds three things here: verification in two halves, so a proxy can look up a request's claimed author before it spends a signature check and can verify a request whose body it never sees (`crates/stratum-node-core/src/lib.rs:25`, `crates/stratum-node-core/src/lib.rs:27`); `PodPath`, the gate's path rules as a type (`crates/stratum-node-core/src/lib.rs:31`); and the admission notice, claim and member states (`crates/stratum-node-core/src/lib.rs:35`).

Read this topic to know what the verifier checks and in what order, what a caller still has to do for itself (replay protection, the full claim procedure), how signing refuses to proceed if the curve library ever stops using the caller's randomness, and which contract rules live here as opposed to in the controller.

Its dependencies are `k256` (BIP-340), `sha2`, `bech32`, `base64`, `serde`/`serde_json`, `hex`, `thiserror` and `zeroize` (`crates/stratum-node-core/Cargo.toml:25`). No curve arithmetic is written here: `schnorr.rs` is a thin adapter over `k256::schnorr` (`crates/stratum-node-core/src/schnorr.rs:3`).

Not covered: where the controller rebuilds the trusted URL from `Host`, records event IDs, and checks `node` and `operation_id` in mutating bodies (NODE-03, FLOW-01). Those rules are in the contract's profile (`docs/expectations/step-1.md:33`) but are enforced by the caller, not by this crate.

## For the business

Every action an administrator takes on a node is a request signed with their Nostr key. This library is the piece that decides whether a signature is genuine, whether it was made for this exact request, and whether it is fresh. Because it is published, anyone can check how a Stratum node authenticates its owner, and any client (the official CLI, a browser extension, a third-party tool) can produce requests the node will accept.

It also defines the one document a new owner signs to claim a node. The bytes the node hands out are the bytes that are signed and the bytes that come back; nothing is re-encoded in between, so there is no room for a client and server to disagree about what was agreed.

The library does not, by itself, stop a captured request being sent twice within a minute. The node has to remember every request it has accepted. That split is deliberate, and it is why the node keeps a durable replay table.

## PUB-01.1 The public types and how they relate

```mermaid
classDiagram
    class DidNostr {
        +from_bytes() did.rs:47
        +from_hex() did.rs:64
        +from_npub() did.rs:79
        32-byte x-only key, on the curve
    }
    class NostrSecretKey {
        +public()
        +sign_event()
        +sign_request()
        +sign_request_with_nonce()
        secret.rs:52
        no Clone, no Serialize, redacted Debug
    }
    class UnsignedEvent {
        +new() event.rs:47
        +with_tag() event.rs:65
    }
    class SignedEvent {
        +from_json() event.rs:198
        +author() event.rs:220
        id and signature verified on parse
    }
    class ExpectedRequest {
        +method
        +url
        +body
        request.rs:36
    }
    class RequestPolicy {
        +with_max_clock_skew() request.rs:115
        +with_max_token_bytes() request.rs:128
    }
    class VerifiedRequest {
        +signer() request.rs:161
        +event_id() request.rs:166
        +payload() request.rs:177
    }
    class ClaimBody {
        +new() claim.rs:133
        +parse() claim.rs:157
        +check() claim.rs:198
        +sha256() claim.rs:231
        exact bytes kept, no serde
    }
    NostrSecretKey --> UnsignedEvent : signs
    NostrSecretKey --> SignedEvent : produces
    NostrSecretKey --> DidNostr : public principal
    SignedEvent --> DidNostr : author
    VerifiedRequest --> DidNostr : signer
    ClaimBody --> DidNostr : node and claimant
```

**What it shows.** The crate's public surface (`crates/stratum-node-core/src/lib.rs:92`): one principal type, one secret-key type that can only sign, events in an unsigned and a verified form, the request-verification trio, and the claim body.

**Why it is this way.** The contract asks the published crates to keep invariant-carrying fields private behind validated constructors with matching `Deserialize` and to expose no dependency-specific crypto type (`docs/expectations/step-1.md:59`). `DidNostr` can only be built from a valid curve point (`crates/stratum-node-core/src/did.rs:48`), and a `SignedEvent` can only be obtained by parsing JSON that verifies (`crates/stratum-node-core/src/event.rs:198`), so holding either is proof of validity.

**Invariant:** the secret key cannot be cloned, serialised or displayed, and its `Debug` shows only the public principal (`crates/stratum-node-core/src/secret.rs:21`, `crates/stratum-node-core/src/secret.rs:276`, re-exported at `crates/stratum-node-core/src/lib.rs:105`), which is what E1.12's "secret bytes never appear in Debug output" rests on for the operator's key.

**Open (ADR D14 vs core):** ADR D14 says to record a `key_suite` on every principal so a later signature migration can run two suites side by side (`docs/design/ADR.md:48`); `DidNostr` is a bare 32-byte x-only key with no suite field (`crates/stratum-node-core/src/did.rs:38`). Is the suite meant to live in the store beside each DID rather than in this type?

## PUB-01.2 The signed-request verifier, check by check

```mermaid
flowchart TB
    IN["Authorization header, expected request,<br/>now, policy<br/>request.rs:241"]
    SZ{"header longer than<br/>max_token_bytes?<br/>request.rs:564"}
    SC{"scheme Nostr,<br/>case-insensitive?<br/>request.rs:573"}
    B64["standard padded base64 decode<br/>request.rs:576"]
    EV["structural parse, then<br/>id recomputed, BIP-340 verified<br/>request.rs:450, request.rs:541"]
    K{"kind 27235?<br/>request.rs:542"}
    TG["collect u, method, payload,<br/>duplicate or extra value refused<br/>request.rs:545"]
    UM{"u equals expected url and<br/>method equals expected method,<br/>byte for byte<br/>request.rs:548"}
    PL{"body present?<br/>request.rs:485"}
    PY["payload tag required,<br/>64 lowercase hex, equals SHA-256 of body<br/>request.rs:489"]
    PN["payload tag refused<br/>request.rs:495"]
    TM{"created_at within skew<br/>of now, inclusive<br/>request.rs:597"}
    OK["VerifiedRequest:<br/>signer, event id, created_at, payload<br/>request.rs:499"]
    ERR["VerifyRequestError, first failed check<br/>request.rs:653"]
    IN --> SZ
    SZ -- "yes" --> ERR
    SZ -- "no" --> SC
    SC -- "no" --> ERR
    SC -- "yes" --> B64 --> EV --> K
    K -- "no" --> ERR
    K -- "yes" --> TG --> UM
    UM -- "no" --> ERR
    UM -- "yes" --> PL
    PL -- "yes" --> PY --> TM
    PL -- "no" --> PN --> TM
    TM -- "no" --> ERR
    TM -- "yes" --> OK
```

**What it shows.** `verify_request` refuses at the first failed check, cheapest first: a length bound on the unauthenticated header, the scheme, base64, then full event verification, kind, the three profile tags, URL and method, the body digest, and finally freshness.

**Why it is this way.** The profile is the contract's (`docs/expectations/step-1.md:33`), and it is deliberately stricter than NIP-98: duplicates of `u`, `method` or `payload` are refused rather than first-wins (`crates/stratum-node-core/src/request.rs:636`). The `payload` rule was changed from "exactly one" to "mandatory with a body, refused without" because a body-less request has nothing to hash (`docs/expectations/step-1.md:93`). No error variant carries request text, so every refusal is safe to log (`crates/stratum-node-core/src/request.rs:650`).

**Invariant:** the URL the verifier compares against is the caller's, never one copied from the token (`crates/stratum-node-core/src/request.rs:20`); a server that passed the token's own `u` back in would defeat the URL binding, and nothing in this crate can detect that.

**Invariant:** a verified request is not single-use: the same header verifies again until it leaves the time window, and durable replay protection keyed by `event_id` belongs to the caller (`crates/stratum-node-core/src/request.rs:210`, `crates/stratum-node-core/src/lib.rs:51`).

## PUB-01.3 The clock-skew window can narrow but never widen

```mermaid
flowchart TB
    NEW["RequestPolicy new,<br/>skew 60 s, token cap 64 KiB<br/>request.rs:95"]
    SET["with_max_clock_skew(skew)<br/>request.rs:115"]
    CMP{"skew longer than 60 s,<br/>compared in nanoseconds?<br/>request.rs:116"}
    REF["ClockSkewTooWide,<br/>caller keeps the old policy<br/>request.rs:117"]
    NAR["policy with narrower window<br/>request.rs:122"]
    TOK["with_max_token_bytes, no upper bound<br/>request.rs:128"]
    NEW --> SET --> CMP
    CMP -- "yes" --> REF
    CMP -- "no" --> NAR
    NEW --> TOK
```

**What it shows.** The only knob on freshness can tighten the ±60 s window and refuses anything wider, down to 60.5 s.

**Why it is this way.** A contract change: "Clock-skew window can be tightened by policy but never widened past 60 s", because a setter that widens it contradicts the profile (`docs/expectations/step-1.md:97`). The comparison is exact on nanoseconds; within the limit, sub-second precision is ignored at verify time because `created_at` is whole seconds (`crates/stratum-node-core/src/request.rs:106`).

**Invariant:** every `RequestPolicy` enforces at least the profile's freshness; the field is private and its only setter checks the bound (`crates/stratum-node-core/src/request.rs:80`, `crates/stratum-node-core/src/request.rs:116`).

**Open:** the header-size cap has no upper bound on its setter (`crates/stratum-node-core/src/request.rs:128`), so a caller can widen the work spent on unauthenticated input without limit. The default is 64 KiB (`crates/stratum-node-core/src/request.rs:92`); is a ceiling intended, as for the skew?

## PUB-01.4 Parsing an event: what "verified" means

```mermaid
flowchart TB
    J["event JSON bytes<br/>event.rs:198"]
    OBJ["a single JSON object only,<br/>unknown fields refused, trailing data refused<br/>event.rs:316"]
    ID["id 64 lowercase hex<br/>event.rs:326"]
    PK["pubkey is a valid x-only key<br/>event.rs:327"]
    SG["sig 128 lowercase hex<br/>event.rs:329"]
    ET["no empty tag<br/>event.rs:330"]
    TX["no control character NIP-01 writes raw<br/>event.rs:333"]
    RC["recompute SHA-256 of<br/>0, pubkey, created_at, kind, tags, content<br/>event.rs:361"]
    EQ{"recomputed id equals claimed id?<br/>event.rs:368"}
    VS{"BIP-340 verifies over the id?<br/>event.rs:371"}
    OK["SignedEvent<br/>event.rs:374"]
    BAD["ParseEventError<br/>event.rs:389"]
    J --> OBJ --> ID --> PK --> SG --> ET --> TX --> RC --> EQ
    EQ -- "no" --> BAD
    EQ -- "yes" --> VS
    VS -- "no" --> BAD
    VS -- "yes" --> OK
```

**What it shows.** A `SignedEvent` exists only after its ID has been recomputed from the NIP-01 preimage (`crates/stratum-node-core/src/event.rs:481`) and the signature checked against that ID. The claimed `created_at` is carried as signed and not checked against any clock here (`crates/stratum-node-core/src/event.rs:224`).

**Why it is this way.** The preimage is serialised with `serde_json`, which escapes some control characters differently from NIP-01; rather than hand-write a serialiser, the crate refuses those characters on both the signing and parsing sides (`crates/stratum-node-core/src/event.rs:473`; the signing side asks `crates/stratum-node-core/src/event.rs:103`, the parsing side `crates/stratum-node-core/src/event.rs:333`), so an ID it computes is always the ID any NIP-01 implementation computes.

**Invariant:** each key and ID has exactly one accepted text form: lowercase hex only, uppercase refused (`crates/stratum-node-core/src/did.rs:57`), so equality of text is equality of value.

## PUB-01.5 Signing a request: the order is fixed

```mermaid
sequenceDiagram
    autonumber
    participant CL as caller
    participant SR as sign_request, sign_request_with_nonce<br/>crates/stratum-node-core/src/secret.rs:254
    participant SE as sign_event<br/>crates/stratum-node-core/src/secret.rs:130
    participant SN as schnorr sign<br/>crates/stratum-node-core/src/schnorr.rs:52
    CL->>SR: request, created_at, a 16-byte nonce or none, 32 bytes aux randomness (crates/stratum-node-core/src/secret.rs:242)
    SR->>SR: kind 27235 with u then method tag (:261)
    SR->>SR: payload tag only when a body is present, even empty (:264)
    SR->>SR: nonce tag last, only when a nonce is given (:267)
    SR->>SE: the unsigned event (:270)
    SE->>SE: refuse empty tag or unsupported character (crates/stratum-node-core/src/event.rs:108)
    SE->>SE: compute the event id for this key (crates/stratum-node-core/src/event.rs:114)
    SE->>SN: sign the id with the caller's aux bytes (crates/stratum-node-core/src/schnorr.rs:52)
    SN->>SN: one-shot aux source handed to k256 (:57)
    SN-->>SE: signature only if exactly one 32-byte draw happened (:69)
    SE-->>SR: SignedEvent
    SR-->>CL: Nostr then base64 of event JSON (crates/stratum-node-core/src/secret.rs:272)
```

**What it shows.** The header a client sends is built in one direction: profile tags, then the event ID, then a BIP-340 signature over the ID with randomness the caller supplied. `sign_request` and `sign_request_with_nonce` share one body and differ only in the last tag (`crates/stratum-node-core/src/secret.rs:194`, `crates/stratum-node-core/src/secret.rs:249`).

**Why it is this way.** The crate reads no random source (`crates/stratum-node-core/src/lib.rs:40`), so signing takes the auxiliary bytes as a parameter. `sign_request` produces exactly what `verify_request` accepts for the same request inside the window (`crates/stratum-node-core/src/secret.rs:157`), which is why the contract names it as the producer of the wire header (`docs/expectations/step-1.md:125`). The event ID covers the whole-second time and the tags but not the signature, so without a nonce two identical requests signed in one second are one event and a server that keeps event IDs refuses the second; a distinct nonce makes each signing a distinct event, and the nonce is a parameter for the same reason the auxiliary bytes are (`crates/stratum-node-core/src/secret.rs:201`, `crates/stratum-node-core/src/secret.rs:209`). The verifiers ignore tags outside the profile, so a nonce changes nothing they check (`crates/stratum-node-core/src/secret.rs:212`, `crates/stratum-node-core/src/lib.rs:109`, `docs/expectations/step-2.md:221`).

**Invariant:** the method is signed exactly as given, with no case folding, matching the verifier's byte comparison (`crates/stratum-node-core/src/secret.rs:154`, `crates/stratum-node-core/src/secret.rs:263`; the verifier at `crates/stratum-node-core/src/request.rs:551`).

## PUB-01.6 The one-shot auxiliary randomness adapter

```mermaid
stateDiagram-v2
    [*] --> Fresh : AuxRand new
    Fresh --> Drawn : fill_bytes of exactly 32
    Fresh --> Refused : any other draw
    Drawn --> Refused : any further draw
    Refused --> Refused : any draw
    Drawn --> [*] : finish gives the signature or ZeroNonce
    Refused --> [*] : finish gives AuxRandNotUsed
    Fresh --> [*] : finish gives AuxRandNotUsed
    note right of Drawn
        INVARIANT: no signature is returned unless
        k256 took the caller's 32 bytes exactly once,
        crates/stratum-node-core/src/schnorr.rs:69
    end note
```

**What it shows.** `AuxRand` hands `k256` the caller's bytes for the first 32-byte request and refuses everything else; `finish` turns any state other than `Drawn` into an error even when `k256` returned a signature (`crates/stratum-node-core/src/schnorr.rs:67`).

**Why it is this way.** A future `k256` that drew randomness differently would otherwise sign with substitute data without anyone noticing (`crates/stratum-node-core/src/schnorr.rs:47`). The adapter zeroises its copy of the bytes on drop (`crates/stratum-node-core/src/schnorr.rs:114`). Signing and verification are pinned to the published BIP-340 vectors, as E1.7 requires (`crates/stratum-node-core/src/schnorr.rs:154`, `docs/expectations/step-1.md:49`).

**Debt:** zeroising the secret key is best effort: temporary copies made while parsing are not all reachable, and memory dumps and swap are out of reach (`crates/stratum-node-core/src/secret.rs:23`), consistent with the trust boundary's carve-out (`docs/expectations/step-1.md:13`).

## PUB-01.7 Accepting a claim: what the crate checks and what the caller must

```mermaid
flowchart TB
    subgraph LIB["checked by stratum-node-core"]
        V["1 verify_request with the received body,<br/>payload equals SHA-256 of those bytes<br/>claim.rs:58"]
        P["2 ClaimBody parse, version 1 only,<br/>unknown or duplicate fields refused<br/>claim.rs:157"]
        C["4 check: expiry, then node,<br/>then claimant<br/>claim.rs:204"]
    end
    subgraph CALLER["left to the server"]
        L["3 look up the outstanding challenge by nonce,<br/>compare stored bytes with received bytes<br/>claim.rs:62"]
        T["5 one transaction: consume nonce, record event id,<br/>bind administrator, commit config hashing to config_sha256<br/>claim.rs:69"]
    end
    V --> P --> L --> C --> T
```

**What it shows.** The five-step procedure the type documents for accepting a claim. Steps 1, 2 and 4 are this crate's; the steps that prove the server issued this body and that make acceptance single-use are the server's.

**Why it is this way.** The contract fixes "one immutable claim body": the server returns the exact bytes to sign and the client returns them verbatim (`docs/expectations/step-1.md:32`). `ClaimBody` therefore has no serde implementation, keeps its bytes, and compares by bytes (`crates/stratum-node-core/src/claim.rs:44`), so nothing is re-serialised for hashing.

**Invariant:** `check` is partial by design and documented as such: a client-written body with any nonce, expiry, base revision or config digest passes it once signed (`crates/stratum-node-core/src/claim.rs:50`, `crates/stratum-node-core/src/claim.rs:184`); only the byte comparison against the stored challenge in step 3 proves origin.

**Invariant:** a claim is live strictly before `expires_at` and refused at that second (`crates/stratum-node-core/src/claim.rs:204`).

## PUB-01.8 Identifiers and their one canonical form

```mermaid
flowchart TB
    subgraph HEX["lowercase hex, fixed length"]
        E["EventId, 32 bytes<br/>id.rs:124"]
        S["Sha256Digest, 32 bytes,<br/>of(data) hashes with sha2<br/>id.rs:146"]
        CH["ChallengeId, 16 bytes<br/>id.rs:169"]
        IV["InvitationId, 16 bytes,<br/>a name, not a credential<br/>id.rs:194"]
    end
    subgraph INT["integers"]
        R["Revision u64, 0 means none<br/>id.rs:214"]
        U["UnixTime u64 seconds,<br/>abs_diff used for skew<br/>id.rs:295"]
    end
    subgraph TXT["bounded text"]
        O["OperationId: 1 to 64 chars of<br/>ASCII letters, digits, underscore, hyphen<br/>id.rs:345"]
    end
    D["DidNostr: did:nostr: then 64 hex,<br/>or npub, validated on the curve<br/>did.rs:122"]
```

**What it shows.** Every identifier that crosses the wire has a single text form, validated on construction and on deserialisation, so the controller, the CLI and the store never disagree about whether two values are equal.

**Why it is this way.** The contract's wire shapes fix DIDs as `did:nostr:<64 hex>` and digests and IDs as lowercase hex (`docs/expectations/step-1.md:125`). ADR D10 makes `did:nostr` the principal for every authority relationship (`docs/design/ADR.md:20`).

**Invariant:** an operation ID cannot carry spaces, separators or more than 64 characters (`crates/stratum-node-core/src/id.rs:349`, `crates/stratum-node-core/src/id.rs:352`), which bounds what the controller stores per operation in its replay table.

## PUB-01.9 Verifying in two halves

```mermaid
flowchart TB
    PA["UnverifiedRequest parse<br/>crates/stratum-node-core/src/request.rs:448"]
    DH["size cap, scheme, base64<br/>crates/stratum-node-core/src/request.rs:449"]
    SP["structural event parse only,<br/>no id or signature check yet<br/>crates/stratum-node-core/src/request.rs:450"]
    CA["claimed_author, unverified<br/>crates/stratum-node-core/src/request.rs:458"]
    LK["caller looks the author up,<br/>for example in a member directory"]
    VB["verify, body known<br/>crates/stratum-node-core/src/request.rs:477"]
    VW["verify_without_body<br/>crates/stratum-node-core/src/request.rs:517"]
    CP["id, signature, kind, tags, url, method<br/>crates/stratum-node-core/src/request.rs:537"]
    PD["payload tag equals SHA-256 of the body<br/>crates/stratum-node-core/src/request.rs:489"]
    PF["payload tag only checked for form<br/>crates/stratum-node-core/src/request.rs:524"]
    VR["VerifiedRequest<br/>crates/stratum-node-core/src/request.rs:499"]
    BU["BodyUncheckedRequest, claimed payload<br/>crates/stratum-node-core/src/request.rs:526"]
    PA --> DH --> SP --> CA --> LK
    LK --> VB --> CP
    LK --> VW --> CP
    CP -- "verify" --> PD --> VR
    CP -- "verify_without_body" --> PF --> BU
```

**What it shows.** `UnverifiedRequest` parses a header once and exposes the author and event ID the event claims, before any signature is checked (`crates/stratum-node-core/src/request.rs:427`). Either completion consumes it, and the time window is checked last in both (`crates/stratum-node-core/src/request.rs:498`, `crates/stratum-node-core/src/request.rs:525`). `verify_request` is now `parse` followed by `verify`, so the Step 1 checks and their order are unchanged (`crates/stratum-node-core/src/request.rs:247`). Tags other than `u`, `method` and `payload` are skipped, so a `nonce` tag is accepted by every verifier here (`crates/stratum-node-core/src/request.rs:634`).

**Why it is this way.** The gate refuses, without verifying a signature, a key that is not in its directory, and forwards a body it does not hash; the pod server hashes it (`docs/expectations/step-2.md:50`, `docs/expectations/step-2.md:120`). The signed-request nonce is a contract change accepted by every verifier (`docs/expectations/step-2.md:221`).

**Invariant:** `verify_without_body` never claims a body was checked: it returns a different type, whose payload is only the claimed one (`crates/stratum-node-core/src/request.rs:353`, `crates/stratum-node-core/src/request.rs:380`).

**Invariant:** the claimed author is not a principal: `UnverifiedRequest` exposes no `signer`, only `claimed_author`, and a `VerifiedRequest` or `BodyUncheckedRequest` exists only after the signature verified (`crates/stratum-node-core/src/request.rs:458`, `crates/stratum-node-core/src/request.rs:541`).

## PUB-01.10 `PodPath`: the allow-list and shape rules as a type

```mermaid
flowchart TB
    IN["path, without the query<br/>crates/stratum-node-core/src/pod_path.rs:92"]
    PF{"starts with /pods/, then 64 lowercase hex,<br/>then a slash or exactly .acl?<br/>crates/stratum-node-core/src/pod_path.rs:182"}
    KY{"the hex is a valid x-only key?<br/>crates/stratum-node-core/src/pod_path.rs:194"}
    NP["NotAPodPath, the gate's 404"]
    CH{"every byte in A-Z a-z 0-9 - . _ ~ /?<br/>crates/stratum-node-core/src/pod_path.rs:94"}
    DS{"a . or .. segment?<br/>crates/stratum-node-core/src/pod_path.rs:206"}
    ES{"an empty segment, other than<br/>one trailing slash?<br/>crates/stratum-node-core/src/pod_path.rs:211"}
    SH["ForbiddenCharacter, DotSegment<br/>or EmptySegment, the gate's 400"]
    OK["PodPath with its owner<br/>crates/stratum-node-core/src/pod_path.rs:101"]
    IN --> PF
    PF -- "no" --> NP
    PF -- "yes" --> KY
    KY -- "no" --> NP
    KY -- "yes" --> CH
    CH -- "no" --> SH
    CH -- "yes" --> DS
    DS -- "yes" --> SH
    DS -- "no" --> ES
    ES -- "yes" --> SH
    ES -- "no" --> OK
```

**What it shows.** A `PodPath` is either `/pods/<pk>/<rest>` or exactly `/pods/<pk>.acl`, the root ACL the pod server keeps beside the pod (`crates/stratum-node-core/src/pod_path.rs:22`). There is no percent-decoding, so the path the gate checks is the path the pod server acts on (`crates/stratum-node-core/src/pod_path.rs:33`). The helpers a client needs come with it: the owner, the container test, `join` re-validating the whole result, and the sibling ACL of a resource or container (`crates/stratum-node-core/src/pod_path.rs:150`, `crates/stratum-node-core/src/pod_path.rs:169`). A query string is checked separately and passed on verbatim (`crates/stratum-node-core/src/pod_path.rs:242`).

**Why it is this way.** The contract limits pod paths to unreserved characters with no percent-encoding, because each extra form is another way for the gate and the pod server to read one path two ways (`docs/expectations/step-2.md:202`); outside the allow-list is 404 and a forbidden shape 400 (`docs/expectations/step-2.md:75`). The root ACL is `/pods/<pk>.acl` because that, not the copy inside the pod, is the one the pod server evaluates (`docs/expectations/step-2.md:197`).

**Invariant:** the owner is taken from the path and is always a valid key, so a path can never name a pod of a malformed or uppercase key (`crates/stratum-node-core/src/pod_path.rs:188`, `crates/stratum-node-core/src/pod_path.rs:194`).

**Invariant:** an access-control resource has no ACL of its own: `acl_path` returns `None` for the root ACL and for a resource whose name ends in `.acl` (`crates/stratum-node-core/src/pod_path.rs:170`).

## PUB-01.11 The admission notice and claim

```mermaid
classDiagram
    class AdmissionClaim {
        +new() admission.rs:150
        +parse() admission.rs:173
        +check() admission.rs:206
        +as_bytes() admission.rs:225
        exact bytes kept
    }
    class AdmissionFields {
        node DidNostr
        subject DidNostr
        invitation InvitationId
        notice_sha256 Sha256Digest
        admission.rs:51
    }
    class MemberState {
        Reserved
        Provisioned
        Active
        Cancelled
        admission.rs:326
    }
    AdmissionClaim *-- AdmissionFields
    note for AdmissionClaim "purpose stratum.admission.v1, unknown members refused<br/>crates/stratum-node-core/src/admission.rs:295"
```

**What it shows.** The body a tenant signs to redeem an invitation: exactly `purpose`, `node`, `subject`, `invitation` and `notice_sha256`, with unknown members refused (`crates/stratum-node-core/src/admission.rs:296`). `parse` checks the purpose before the rest, so a body meant for something else is named as such (`crates/stratum-node-core/src/admission.rs:176`). `check` compares the node, the subject with the request's signer, and the notice digest (`crates/stratum-node-core/src/admission.rs:212`, `crates/stratum-node-core/src/admission.rs:215`, `crates/stratum-node-core/src/admission.rs:218`); the invitation itself is judged by the store. The notice is fixed text in this crate, with its digest computed from it (`crates/stratum-node-core/src/admission.rs:20`, `crates/stratum-node-core/src/admission.rs:39`).

**Why it is this way.** The contract fixes the claim's members and the notice's three statements: the operator can read pod data at rest, backups hold it encrypted to the operator's recipients, and Cloudflare will read traffic in transit once the public origin is in use (`docs/expectations/step-2.md:159`). Binding the subject to the signer is what makes an invitation identifier a name rather than a credential (`docs/expectations/step-2.md:57`).

**Invariant:** a signed claim names the notice its signer was shown: a different notice text gives a different digest and `check` refuses it (`crates/stratum-node-core/src/admission.rs:218`).
