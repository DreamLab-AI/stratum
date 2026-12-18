---
id: ND-05
title: Membership, admission and pod provisioning
area: node
governing: [docs/design/ADR.md, docs/design/PRD.md]
adrs: [D03, D04, D06, D12]
sources:
  - docs/design/ADR.md
  - crates/stratum-node-core/src/admission.rs
  - crates/stratum-node-config/src/config.rs
  - crates/stratum-node-config/src/schema.rs
  - crates/stratum-controller/src/api/bootstrap.rs
  - crates/stratum-controller/src/api/members.rs
  - crates/stratum-controller/src/api/steward.rs
  - crates/stratum-controller/src/api/tenant.rs
  - crates/stratum-controller/src/directory.rs
  - crates/stratum-controller/src/pod.rs
  - crates/stratum-controller/src/reconcile.rs
  - crates/stratum-controller/src/quota.rs
  - crates/stratum-store/src/membership.rs
verified_commit: 6c5f77fa606da742a674e976cf36ec89feaf80cd
---
## For developers

This topic maps how a person becomes a member of a node and gets a pod. An administrator (or a listed steward) issues an invitation bound to one identity. That identity redeems it with a signed admission claim, which reserves a membership. A background reconciler then asks the pod server to create the pod, records the result, and the member confirms the pod works. The same machinery tracks suspension, removal, capacity and the per-member quota flag. The decisions behind it are the authority split D03 and D04, the transaction and recovery rule D06 (persist the intent before the external effect, reconcile by a stable operation identifier, retry with a bound) and the operator-reach limits D12.

It covers the bootstrap claim that binds the first administrator, the invitation and member states, the redemption order, the steward route, pod provisioning after a crash, and quota and capacity. It does not cover the store's tables (ND-04), the controller's route table (ND-08), suspension enforcement at the gate beyond naming its edge (GT-01) or purge and archive (ND-07).

## For the business

A node admits people only by invitation. The administrator, or a steward the administrator has listed, writes an invitation for one specific identity, with an expiry. That person reads the node's admission notice, signs a claim that includes the notice's fingerprint, and the node reserves a place for them. A small background worker then asks the pod server to create their storage. If the pod server is down or the node restarts half way, the worker asks again, and asking twice does no harm. Capacity is counted so a node never admits more people than its configured limit, and each member's storage use is measured once a minute so an over-quota member can be flagged. Stewards can only fill free places with new people; they cannot suspend, remove or list anyone.

## ND-05.1 Invitation life

```mermaid
stateDiagram-v2
    [*] --> Issued: issue_invitation or issue_steward_invitation (membership.rs:666-677)
    Issued --> Expired: derived when now reaches expires_at, never stored (membership.rs:160)
    Issued --> Redeemed: redeem by the invited key (membership.rs:911-914)
    Issued --> Revoked: revoke_invitation (membership.rs:748)
    Issued --> Revoked: cancel or remove of the key revokes unredeemed ones (membership.rs:1178)
    Redeemed --> [*]
    Revoked --> [*]
    Expired --> [*]
```

**What it shows.** Only three states are stored (`issued`, `redeemed`, `revoked`); `expired` is worked out whenever an invitation is read, from its expiry (`crates/stratum-store/src/membership.rs:156-165`). An invitation names one subject key and the generation of membership it admits (`crates/stratum-store/src/membership.rs:666-677`). An administrator's invitation may live from 60 seconds to 30 days (`crates/stratum-controller/src/api/members.rs:39-43`).

**Why it is this way.** Deriving `expired` means no job has to flip invitations to expired and nothing can leave one issued after its time. The generation lets an invitation be bound to the next membership of a returning key: reusing an operation identifier after a key has left is a conflict, not a replay, because the identifier is bound to the generation that would be admitted (`crates/stratum-store/src/membership.rs:604-619`). Cancelling or removing a member revokes every invitation for that key that is still issued (`crates/stratum-store/src/membership.rs:1178`).

**Invariant:** an invitation is for exactly one subject, and redeeming it as any other key is refused as `NotInvited` (`crates/stratum-store/src/membership.rs:881-883`), which the route reports in the same uniform form as an unknown invitation (`crates/stratum-controller/src/api/tenant.rs:135-137`).

## ND-05.2 Redemption

```mermaid
sequenceDiagram
    participant T as Tenant client
    participant G as Gate
    participant C as Controller tenant.sock
    participant S as Store
    participant R as Reconciler
    T->>G: POST admission redeem, signed, body is the claim
    G->>C: forward after grammar, Host, Origin, rate and size checks (tenant.rs:5-8)
    C->>S: refuse a verified signer who is suspended (tenant.rs:174)
    C->>S: authenticate, stored response by event id (tenant.rs:175-178)
    C->>C: parse claim, check node, subject and notice digest (tenant.rs:180-188)
    C->>S: redeem with Admission, one immediate transaction (tenant.rs:208-213)
    S->>S: not suspended, then seen event id (membership.rs:861-869)
    S->>S: intake open, invitation exists and is for this key (membership.rs:876-883)
    S->>S: issued not expired, right generation (membership.rs:884-902)
    S->>S: earlier pod data and workspace gone (membership.rs:903)
    S->>S: slots used below max tenants (membership.rs:904-909)
    S->>S: invitation redeemed, member reserved, audit, response stored (membership.rs:911-952)
    S-->>C: Admitted
    C->>R: notify the reconciler (tenant.rs:218-220)
    C-->>T: 200 with membership, notice and pod URL
```

**What it shows.** The order of a redemption. The admission notice is a fixed text whose SHA-256 the client signs into the claim, so the node can show which words the tenant accepted (`crates/stratum-node-core/src/admission.rs:12-19`). The claim check runs in a fixed order: node, then subject, then notice digest (`crates/stratum-node-core/src/admission.rs:206-222`). The store step holds every later check in one immediate transaction, so a redemption cannot be overtaken by another (`crates/stratum-store/src/membership.rs:843-845`).

**Why it is this way.** A suspended signer is refused before the stored-response lookup, so a suspended key cannot read an old success back (`crates/stratum-controller/src/api/tenant.rs:152-155`). Invitation refusals are one status and body to anyone but the invited identity, so a stranger learns nothing about whether an invitation exists (`crates/stratum-controller/src/api/tenant.rs:17-20`). The reserved member row and its audit record are written in the same transaction as the redeemed invitation, so a crash after commit leaves a reserved member for the reconciler to find (`crates/stratum-store/src/membership.rs:936-952`). A key that already holds a live membership gets `AlreadyMember` and its current membership back, not an error (`crates/stratum-store/src/membership.rs:870-873`).

**Invariant:** the redemption's replay key is stored under the event identifier only, because the provisioning operation lives on the member row and not among the administrator's operation identifiers (`crates/stratum-store/src/membership.rs:944-951`).

**Open:** the notice tells the member that the operator can read pod data on the node, that backups hold it encrypted to operator-chosen recipients, and that Cloudflare terminates TLS for the public origin (`crates/stratum-node-core/src/admission.rs:20-27`). D12 is the operator-reach decision; this topic's sources do not say whether the notice text is checked against D12 when either changes.

## ND-05.3 Membership states

```mermaid
stateDiagram-v2
    [*] --> reserved: redeem (admission.rs:317)
    removed --> reserved: redeem, next generation, once pod data is gone
    cancelled --> reserved: redeem, next generation, once pod data is gone
    reserved --> provisioned: pod server created the pod (membership.rs:977)
    reserved --> cancelled: administrator cancels (membership.rs:1139)
    provisioned --> active: owner confirms (membership.rs:1059)
    provisioned --> suspended: administrator suspends
    active --> suspended: administrator suspends
    suspended --> provisioned: resume to remembered state
    suspended --> active: resume to remembered state
    suspended --> removed: administrator removes
    reserved --> provisioned: administrator repair after the pod server accepted the call (membership.rs:1234)
```

**What it shows.** The six states and their transitions as the type documents them (`crates/stratum-node-core/src/admission.rs:313-321`). Three predicates name the sets of states the node acts on so each component decides them in one place: `holds_slot` (capacity: reserved, provisioned, active, suspended), `may_provision` (the reconciler, a recorded failure and a repair: reserved, provisioned, active) and `is_listed` (the gate's directory and the unsigned profile read: provisioned, active, suspended) (`crates/stratum-node-core/src/admission.rs:322-327`, `crates/stratum-node-core/src/admission.rs:430-434`, `crates/stratum-node-core/src/admission.rs:456-460`, `crates/stratum-node-core/src/admission.rs:480-484`). The gate reads the directory with a separate type that treats an unknown state as not admitted (`crates/stratum-node-core/src/admission.rs:599-603`).

**Why it is this way.** A suspended member still holds a slot but nothing may call the pod server on its behalf, which is why `may_provision` is deliberately not `holds_slot` (`crates/stratum-node-core/src/admission.rs:441-444`). A returning key gets the next generation, and a provisioning result must carry the member's own provisioning operation identifier, so a result for an earlier membership cannot land on a later one (`crates/stratum-store/src/membership.rs:966-968`). Confirming twice is harmless: an already-active member gets `AlreadyActive` and nothing is written (`crates/stratum-store/src/membership.rs:1049-1051`).

**Invariant:** a `suspended` signer is refused at the confirm route before any stored response is read (`crates/stratum-controller/src/api/tenant.rs:267`).

**Open:** the member row is read back with `members_lenient`, which returns the rows that decode and an error for each that does not; a row that does not decode is a member of unknown state, and a reader must not take its absence to mean the member does not exist (`crates/stratum-store/src/membership.rs:188-193`). The reconciler and the quota measurer both log and skip such a row (`crates/stratum-controller/src/reconcile.rs:127-132`, `crates/stratum-controller/src/quota.rs:133-135`), so an undecodable reserved member waits until the row is repaired; the cited files do not show who is told.

## ND-05.4 Steward authority

```mermaid
flowchart TB
    SG["gate: grammar, Host, Origin, lease, application key, steward list, signature, size, per-steward rate<br/>crates/stratum-controller/src/api/steward.rs:5-8"]
    S1["1. signature over origin plus path with payload tag<br/>crates/stratum-controller/src/api/steward.rs:11-12"]
    S2["2. signer not in membership.stewards: one 403 for every such signer, nothing written<br/>crates/stratum-controller/src/api/steward.rs:13-16"]
    S3["3. stored response by event id<br/>crates/stratum-controller/src/api/steward.rs:17-18"]
    S4["4 to 6. body, invitations enabled, expires_in within the steward TTL<br/>crates/stratum-controller/src/api/steward.rs:19-23"]
    S5["7. one transaction: not own key, not a removed key, not a member, free capacity, workspace check<br/>crates/stratum-controller/src/api/steward.rs:24-33"]
    OUT["201 with invitation and join URL, response stored<br/>crates/stratum-controller/src/api/steward.rs:35-37"]
    NO["a steward cannot revoke, list, suspend or remove<br/>crates/stratum-controller/src/api/steward.rs:38-40"]
    SG --> S1 --> S2 --> S3 --> S4 --> S5 --> OUT
    OUT -.-> NO
```

**What it shows.** The one thing a steward may do: issue an invitation for a new key within the node's free capacity. The route is on the tenant socket and authenticates the request again after the gate (`crates/stratum-controller/src/api/steward.rs:1-9`). A steward is a key listed in `membership.stewards`; the administrator is not a steward unless also listed (`crates/stratum-controller/src/api/steward.rs:13-15`).

**Why it is this way.** The non-steward check runs ahead of the stored-response lookup, so a stored response is never shown to a signer the running configuration does not list, and a refusal writes nothing (`crates/stratum-controller/src/api/steward.rs:110-118`). In the store the steward's power is to fill free slots with new keys: never its own key, never a key whose membership the administrator ended, never a member (`crates/stratum-store/src/membership.rs:630-645`). The capacity test counts members that hold a slot plus invitations that are still issued and unexpired, inside the one transaction, so two stewards racing cannot both take the last place (`crates/stratum-store/src/membership.rs:653-659`, `crates/stratum-store/src/membership.rs:1578-1585`).

**Invariant:** the audit record of a steward's invitation names the steward as actor with `via: steward` (`crates/stratum-store/src/membership.rs:688-690`).

**Debt:** the steward route and the administrator route take the same request shape but bound the lifetime differently: the steward module imports the administrator's lower bound `MIN_INVITATION_TTL_SECS` and reads its upper bound from `membership.steward_invitation_ttl_secs` (`crates/stratum-controller/src/api/steward.rs:53`, `crates/stratum-controller/src/api/steward.rs:133-140`), while the administrator's upper bound is the constant of 30 days (`crates/stratum-controller/src/api/members.rs:39-40`). A change to the lower bound moves both routes and a change to the upper bound moves only one. The config field's own bounds are a third copy (`crates/stratum-node-config/src/schema.rs:608`).

## ND-05.5 Pod provisioning resumes after a crash

```mermaid
sequenceDiagram
    participant X as Redeem or start
    participant R as Reconciler
    participant S as Store
    participant P as Pod server
    X->>R: wake (reconcile.rs:100)
    R->>S: list members, keep those still reserved (reconcile.rs:113-142)
    R->>R: take the writer lock (reconcile.rs:164)
    R->>S: re-read: same state, generation and operation (reconcile.rs:168)
    alt no longer the same work
        R->>R: skip (reconcile.rs:170)
    else still reserved
        R->>P: POST admin provision once, 10 second deadline (pod.rs:124-134)
        P-->>R: 200 with the pod URL
        R->>R: URL must equal the promised URL (pod.rs:140)
        Note over R,S: a crash here leaves a pod the store does not know
        R->>S: mark_provisioned with the operation id (reconcile.rs:236-239)
        S-->>R: Provisioned, one audit record
        R->>R: publish a directory revision (reconcile.rs:240-242)
        R->>R: ask the quota measurer to measure the pod (reconcile.rs:256)
    end
    Note over R,P: after a restart the call repeats, the pod server answers with the same URL, and the transition is recorded then
    R->>R: on failure record last error, retry with a doubling delay (reconcile.rs:245-250)
```

**What it shows.** How a reserved member becomes a provisioned one and why a crash is safe. The pod call and the store write are two steps; a crash between them leaves a pod the store does not know about, the next start calls the admin route again, and the pod server answers with the same URL without changing anything (`crates/stratum-controller/src/reconcile.rs:22-25`). `mark_provisioned` leaves an already provisioned or active member alone and writes no second audit record, so a repeated call records the transition once (`crates/stratum-store/src/membership.rs:966-970`). A test hook stops the reconciler exactly after a successful pod call (`crates/stratum-controller/src/reconcile.rs:226-229`).

**Why it is this way.** D06 asks for the intent to be persisted before the external effect and reconciled by a stable operation identifier (`docs/design/ADR.md:26`): the reserved row and its operation identifier are the persisted intent, and the pod server's answer is idempotent. The controller calls exactly two pod routes over plain HTTP, once each, with no retry inside a call, no redirect, no proxy and no pooled connection that could be silently re-sent (`crates/stratum-controller/src/pod.rs:5-9`, `crates/stratum-controller/src/pod.rs:107-114`). The returned `podUrl` must be exactly the URL the node promised, or the call fails as `WrongUrl` (`crates/stratum-controller/src/pod.rs:140-142`). The writer lock is taken before the re-read so a cancel, a repair or a cancel followed by a new redemption cannot be overtaken (`crates/stratum-controller/src/reconcile.rs:4-9`).

**Invariant:** only `reserved` members are provisioned from here, and the store refuses to record provisioning for a suspended or removed member (`crates/stratum-controller/src/reconcile.rs:17-19`).

**Open:** the retry delay doubles up to a cap of 60 seconds and the pass loops while any member is reserved, so a member whose pod server never recovers is retried at that cap with no attempt limit (`crates/stratum-controller/src/reconcile.rs:12-15`, `crates/stratum-controller/src/reconcile.rs:317-321`, `crates/stratum-controller/src/reconcile.rs:383`); D06 says to retry boundedly (`docs/design/ADR.md:26`), and the cited files do not say whether a capped delay is what it means.

**Open:** the pod server is pinned to one version, and any other reported version makes the node `degraded` (`crates/stratum-controller/src/pod.rs:23-25`); the decision records that justify the pin's value are not among this topic's sources.

## ND-05.6 Quota and capacity

```mermaid
flowchart TB
    subgraph CAP["Capacity: members and invitations"]
        MAX["membership.max_tenants, 1 to 10000<br/>crates/stratum-node-config/src/config.rs:230-233"]
        SLOT["slots used: members whose state holds a slot<br/>crates/stratum-store/src/membership.rs:1587-1595"]
        OUT["outstanding: invitations issued and unexpired<br/>crates/stratum-store/src/membership.rs:1578-1585"]
        RD["redeem refuses at max: CapacityExhausted<br/>crates/stratum-store/src/membership.rs:904-909"]
        SI["steward issue refuses at slots plus outstanding: NoCapacity<br/>crates/stratum-store/src/membership.rs:653-659"]
    end
    subgraph QUO["Quota: one pod measured at a time"]
        MEAS["measure each listed member every 60 seconds, requested pods first up to 8 a turn<br/>crates/stratum-controller/src/quota.rs:36-44"]
        WALK["regular files only, links not followed, hard link counted once<br/>crates/stratum-controller/src/quota.rs:17-19"]
        FLAG["over_quota decided from the configured limit, generation checked by the store<br/>crates/stratum-controller/src/quota.rs:200-207"]
        PUB["a change publishes a directory revision under the same lock<br/>crates/stratum-controller/src/quota.rs:206-211"]
    end
    subgraph SPACE["Volume free space"]
        FREE["statvfs free bytes against limits.min_pod_free_bytes, zero turns it off<br/>crates/stratum-controller/src/reconcile.rs:298-311"]
        PW["pod_writes is paused, low_space or open: a pause wins<br/>crates/stratum-controller/src/directory.rs:170-180"]
    end
    MAX --> RD
    MAX --> SI
    SLOT --> RD
    SLOT --> SI
    OUT --> SI
    MEAS --> WALK --> FLAG --> PUB
    FREE --> PW
    PUB --> PW
```

**What it shows.** Three separate limits. Capacity is a count of members and, for stewards only, of open invitations. Quota is a per-member storage measurement. Low space is a node-wide flag from the free space of the pod volume. The measurer holds no store or directory lock during a walk, so a suspension made during a long walk is not held up; a walk longer than 90 seconds is logged and a walk under way at shutdown records nothing (`crates/stratum-controller/src/quota.rs:3-15`). Each measurement carries the generation read before the walk, and the store ignores one for another generation or older than the one it holds (`crates/stratum-controller/src/quota.rs:19-21`).

**Why it is this way.** Requested pods are bounded to eight between two pods of a round, so a stream of requests cannot starve the other members of their measurement (`crates/stratum-controller/src/quota.rs:9-13`). A failed walk changes nothing (`crates/stratum-controller/src/quota.rs:21`). The directory revision for a quota change is published in the same step as the commit, so the gate never sees the flag before the change it announces (`crates/stratum-controller/src/directory.rs:11-16`). The free-space reading is taken from the filesystem's own figure and a failed reading leaves the flag as it was (`crates/stratum-controller/src/pod.rs:196-205`, `crates/stratum-controller/src/reconcile.rs:273-276`).

**Invariant:** `holds_slot` is the one definition of which members count against capacity, and the store builds its SQL from it (`crates/stratum-store/src/membership.rs:1587-1592`).

**Debt:** the administrator's invitation has no capacity rule at issue (`crates/stratum-store/src/membership.rs:1570-1573`), so an administrator can issue more invitations than there are places; the refusal then comes at redemption as `CapacityExhausted`, to a person who already holds an invitation (`crates/stratum-store/src/membership.rs:904-909`).

**Open:** after a start the stored `over_quota` flag stands until the first walk of that pod (`crates/stratum-controller/src/quota.rs:23-24`); how long that window is for a node with many members depends on the 60-second round and one-at-a-time walks, and the cited files do not state a bound.

## ND-05.7 Bootstrap: how the first administrator is bound

```mermaid
flowchart LR
    CH["challenge: preview the requested changes against the head, mint a 16-byte nonce<br/>crates/stratum-controller/src/api/bootstrap.rs:53-97"]
    TTL["claim window 300 seconds<br/>crates/stratum-controller/src/api/bootstrap.rs:20"]
    CL["claim: signature, stored response, then the store's checks<br/>crates/stratum-controller/src/api/bootstrap.rs:112-132"]
    REF["refusals: token missing or wrong, unknown or expired challenge, body or claimant mismatch, stale base<br/>crates/stratum-controller/src/api/bootstrap.rs:34-50"]
    ACT["revision 1 activated, then the running configuration becomes revision 1<br/>crates/stratum-controller/src/api/bootstrap.rs:120-125"]
    BOUND["once bound, a second claim by another key is 403, a challenge is 409<br/>crates/stratum-controller/src/api/bootstrap.rs:56-63 and 133-136"]
    CH --> TTL --> CL
    CL --> REF
    CL --> ACT --> BOUND
```

**What it shows.** The first administrator is bound by a two-step proof: the node issues a challenge that commits to the exact claim body and the exact initial configuration text, and the claimant signs a claim carrying that body and presents the single-use bootstrap token. Until an administrator is bound, a challenge can be requested; afterwards a challenge request is refused as a conflict after checking the caller is the administrator (`crates/stratum-controller/src/api/bootstrap.rs:53-63`).

**Why it is this way.** The claim's order is the signature, then the stored response by event identifier, so a resend after a lost response gets the stored result before any token, freshness or already-bound check (`crates/stratum-controller/src/api/bootstrap.rs:112-118`). The challenge commits the configuration text by its SHA-256 so a claim cannot swap the configuration it was issued for (`crates/stratum-controller/src/api/bootstrap.rs:85-92`). If activating revision 1 fails, readiness reports `degraded` and the process keeps the configuration that matches the store's active marker until the next start activates the head (`crates/stratum-controller/src/api/bootstrap.rs:120-125`).

**Invariant:** the number of outstanding challenges is bounded by configuration, and a request past the bound is refused (`crates/stratum-controller/src/api/bootstrap.rs:93-97`, `crates/stratum-controller/src/api/bootstrap.rs:29`).
