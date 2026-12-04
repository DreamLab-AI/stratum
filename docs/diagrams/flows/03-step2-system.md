---
id: FLOW-03
title: Step 2 end to end, admission, quiesced backup, offline restore, deployment
area: flows
governing: [docs/expectations/step-2.md, docs/design/ADR.md]
adrs: [D03, D04, D06, D08, D14]
sources:
  - crates/stratum-store/src/membership.rs
  - crates/stratum-store/src/schema.rs
  - crates/stratum-store/src/store.rs
  - crates/stratum-controller/src/api/tenant.rs
  - crates/stratum-controller/src/api/members.rs
  - crates/stratum-controller/src/api/admin.rs
  - crates/stratum-controller/src/api/context.rs
  - crates/stratum-controller/src/api/gate.rs
  - crates/stratum-controller/src/api/public.rs
  - crates/stratum-controller/src/reconcile.rs
  - crates/stratum-controller/src/pod.rs
  - crates/stratum-controller/src/sockets.rs
  - crates/stratum-controller/src/server.rs
  - crates/stratum-controller/src/directory.rs
  - crates/stratum-controller/src/backup.rs
  - crates/stratum-controller/src/podarchive.rs
  - crates/stratum-controller/src/restore.rs
  - crates/stratum-controller/src/main.rs
  - crates/stratum-gate/src/handler.rs
  - crates/stratum-gate/src/directory.rs
  - crates/stratum-gate/src/poller.rs
  - crates/stratum-node-cli/src/join.rs
  - crates/stratum-node-cli/src/gate.rs
  - crates/stratum-node-cli/src/session.rs
  - docs/evidence/step-2/e2e-build.md
  - docs/evidence/step-2/review-fixes-controller.md
  - deploy/compose.yml
  - docs/expectations/step-2.md
  - docs/design/ADR.md
verified_commit: ac0750dff26258985cff322e888502238b845356
---
## For developers

Step 2 adds tenants to the node. An administrator invites a `did:nostr`, the invitee redeems the invitation through the gate, the controller asks the pod server to create the pod, and the invitee writes and reads a probe before stating that the pod works. Backup grows to cover every pod, which needs the gate's cooperation, and restore grows to install the pods with the state. This topic follows those four paths across the client (`crates/stratum-node-cli/src/join.rs:103`), the gate (`crates/stratum-gate/src/handler.rs:563`), the controller's tenant and gate sockets (`crates/stratum-controller/src/api/tenant.rs:290`, `crates/stratum-controller/src/api/gate.rs:241`), the store (`crates/stratum-store/src/membership.rs:514`) and the pod server, and ends with the deployment the contract specifies and the Compose project that ships it (`deploy/compose.yml:1`).

The contract is `docs/expectations/step-2.md`: the membership states (`docs/expectations/step-2.md:98`), E2.2 to E2.8 for admission, E2.22 to E2.25 for backup and restore, the wire shapes (`docs/expectations/step-2.md:133`) and the deployment paragraph (`docs/expectations/step-2.md:180`). ADR D03 owns admission, D04 the gate and pod authority, D06 the transaction and reconcile rule, D08 backup and restore, and D14 the post-quantum recipient rule (`docs/design/ADR.md:9`, `docs/design/ADR.md:10`, `docs/design/ADR.md:12`, `docs/design/ADR.md:14`, `docs/design/ADR.md:46`).

Not covered: the gate's own request decisions beyond the points where it meets admission and backup (the gate has its own topic), the pod server's internals, tenant pod export (E2.21), and the Step 1 parts of backup and restore (FLOW-02).

## For the business

A node now holds several people's private storage. The administrator invites one named identity at a time, with an expiry, and can withdraw an invitation that has not been used. The invitee runs one command; it shows them exactly what the operator can see (the notice), asks them to agree, and only after their pod has been created and a test file has been written to it and read back does it mark them as a full member. If the node's answer is lost on the way, running the same command again finishes the job and never admits anyone twice. The node holds a set number of members, and the last place cannot be given to two people at once.

A backup now includes everyone's files, encrypted to the operator's recovery keys. To make it consistent the node briefly refuses new writes to pods while it copies; reading carries on. If it cannot be sure the gate has stopped writing, it refuses to make the backup rather than make a doubtful one. Restoring is a deliberate act with everything stopped, into empty storage, and it is meant to install everything or nothing. Two costs are known: the write pause lasts as long as the whole backup takes, and a crash at the wrong instant during restore can leave pod files in place with no node state beside them.

## FLOW-03.1 Invitation and membership states

```mermaid
stateDiagram-v2
    [*] --> issued: administrator issues
    issued --> redeemed: invitee redeems
    issued --> revoked: administrator revokes
    issued --> expired: expiry time passes
    [*] --> reserved: redemption commits
    reserved --> provisioned: pod server created the pod
    provisioned --> active: owner confirms
    reserved --> cancelled: administrator cancels
    note right of issued
        INSERT crates/stratum-store/src/membership.rs:352
        called at crates/stratum-controller/src/api/members.rs:232
    end note
    note right of redeemed
        UPDATE crates/stratum-store/src/membership.rs:553
        called at crates/stratum-controller/src/api/tenant.rs:175
    end note
    note right of revoked
        UPDATE crates/stratum-store/src/membership.rs:428
        called at crates/stratum-controller/src/api/members.rs:285
    end note
    note right of expired
        derived on read, never stored, crates/stratum-store/src/membership.rs:138
        the column cannot hold it, crates/stratum-store/src/schema.rs:138
    end note
    note right of reserved
        INSERT crates/stratum-store/src/membership.rs:557
        same transaction as the redemption, crates/stratum-controller/src/api/tenant.rs:175
    end note
    note right of provisioned
        UPDATE crates/stratum-store/src/membership.rs:977
        from the reconciler, crates/stratum-controller/src/reconcile.rs:190
        or repair, crates/stratum-controller/src/api/members.rs:452
    end note
    note right of active
        UPDATE crates/stratum-store/src/membership.rs:718
        called at crates/stratum-controller/src/api/tenant.rs:252
    end note
    note right of cancelled
        UPDATE crates/stratum-store/src/membership.rs:788
        called at crates/stratum-controller/src/api/members.rs:394
    end note
```

**What it shows.** Two machines. An invitation is stored `issued`, `redeemed` or `revoked`; `expired` is what an `issued` invitation reads as from its expiry time on. A membership starts `reserved` in the same transaction that marks its invitation `redeemed`, and moves forward only by the four transitions drawn. `active` and `cancelled` have no way out in Step 2.

**Why it is this way.** The contract lists the four invitation states and the four membership states (`docs/expectations/step-2.md:66`, `docs/expectations/step-2.md:98`). Only the reconciler, a repair, the owner's confirmation and an administrator's cancel move a member, and each is its own store method with its own audit record (`crates/stratum-store/src/membership.rs:617`, `crates/stratum-store/src/membership.rs:832`, `crates/stratum-store/src/membership.rs:694`, `crates/stratum-store/src/membership.rs:762`).

**Invariant:** an identity holds at most one membership for ever: `member.did` is the primary key (`crates/stratum-store/src/schema.rs:145`), and a redemption by an identity that already has a row, `cancelled` included, returns that row and consumes nothing (`crates/stratum-store/src/membership.rs:528`). A cancelled key therefore cannot be admitted again in Step 2 (`docs/expectations/step-2.md:219`).

**Invariant:** a cancelled member holds no slot and the invitation stays used: capacity counts only `reserved`, `provisioned` and `active` (`crates/stratum-store/src/membership.rs:300`), and the cancel statement touches only the member row (`crates/stratum-store/src/membership.rs:788`).

**Tension (scope):** the contract describes `active` as the owner's statement that a read and a write worked (`docs/expectations/step-2.md:102`), and the confirm transaction accepts that statement on the strength of the signature and the operation ID alone, with no evidence of a probe (`crates/stratum-store/src/membership.rs:718`). The contract states this on purpose, because the controller holds no tenant key and has no pod access (`docs/expectations/step-2.md:195`).

## FLOW-03.2 Admission end to end

```mermaid
sequenceDiagram
    autonumber
    participant CL as join<br/>crates/stratum-node-cli/src/join.rs:103
    participant GT as gate admission<br/>crates/stratum-gate/src/handler.rs:563
    participant TR as tenant redeem<br/>crates/stratum-controller/src/api/tenant.rs:142
    participant ST as Store redeem<br/>crates/stratum-store/src/membership.rs:514
    participant RC as reconciler run<br/>crates/stratum-controller/src/reconcile.rs:46
    participant PC as PodClient provision<br/>crates/stratum-controller/src/pod.rs:124
    participant PS as pod server
    CL->>GT: GET notice, unsigned (crates/stratum-node-cli/src/join.rs:339)
    GT->>TR: forward over the tenant socket (crates/stratum-gate/src/handler.rs:615)
    TR-->>CL: node, origin, notice, hash (crates/stratum-controller/src/api/tenant.rs:102)
    CL->>CL: node, origin, notice hash must match (crates/stratum-node-cli/src/join.rs:341)
    CL->>GT: GET operation, 403 or 404 means no member (crates/stratum-node-cli/src/join.rs:385)
    CL->>GT: POST redeem, signed (crates/stratum-node-cli/src/join.rs:213)
    GT->>GT: rate limit, body limit (crates/stratum-gate/src/handler.rs:574)
    GT->>TR: forward, Host set to canonical (crates/stratum-gate/src/handler.rs:612)
    TR->>ST: verify, check claim, redeem (crates/stratum-controller/src/api/tenant.rs:175)
    ST-->>TR: reserved, response stored (crates/stratum-store/src/membership.rs:591)
    TR->>RC: wake the reconciler (crates/stratum-controller/src/api/tenant.rs:184)
    TR-->>CL: 200 operation ID, reserved (crates/stratum-controller/src/api/tenant.rs:176)
    RC->>PC: provision the reserved member (crates/stratum-controller/src/reconcile.rs:169)
    PC->>PS: POST /_admin/provision/pk, admin key (crates/stratum-controller/src/pod.rs:125)
    PS-->>PC: 200 podUrl (crates/stratum-controller/src/pod.rs:136)
    PC->>PC: podUrl must equal origin/pods/pk/ (crates/stratum-controller/src/pod.rs:140)
    RC->>ST: mark provisioned, one audit record (crates/stratum-controller/src/reconcile.rs:190)
    CL->>GT: poll GET operation until provisioned (crates/stratum-node-cli/src/join.rs:257)
    CL->>GT: PUT probe, GET it back, DELETE it (crates/stratum-node-cli/src/join.rs:297)
    GT->>PS: a provisioned owner reaches only their own pod (crates/stratum-gate/src/handler.rs:419)
    CL->>GT: POST confirm, signed (crates/stratum-node-cli/src/join.rs:147)
    GT->>TR: forward over the tenant socket (crates/stratum-gate/src/handler.rs:615)
    TR->>ST: provisioned becomes active (crates/stratum-controller/src/api/tenant.rs:252)
    TR-->>CL: 200 did, active, pod URL (crates/stratum-controller/src/api/tenant.rs:243)
```

**What it shows.** Six parties and two clocks. The synchronous path is notice, redeem and confirm, each through the gate and the tenant socket. The provisioning path runs on its own: the redemption wakes the reconciler, which calls the pod server once and records the result; the client polls the operation until it reads `provisioned`, writes and reads a probe in its own pod, and confirms.

**Why it is this way.** The gate forwards admission requests unparsed beyond its grammar, rate and size checks and leaves authentication to the tenant socket (`docs/expectations/step-2.md:131`); the tenant socket verifies against `<canonical origin><path>` whatever `Host` says (`crates/stratum-controller/src/api/tenant.rs:7`). The pod server is called only by the controller with the admin key, which the gate never holds (`docs/expectations/step-2.md:83`). Both the sockets are bound under a private name, set to mode `0600` and renamed into place (`crates/stratum-controller/src/sockets.rs:49`).

**Invariant:** until the gate has a directory it does not know the canonical origin, so it answers 503 to every request, admission routes included (`crates/stratum-gate/src/handler.rs:363`, `docs/expectations/step-2.md:127`).

**Invariant:** the client accepts a pod URL only if it is exactly `<origin>/pods/<its key>/`, or empty while still `reserved` (`crates/stratum-node-cli/src/join.rs:410`, `crates/stratum-node-cli/src/join.rs:411`), and the controller checks the same string on its side before it records `provisioned` (`crates/stratum-controller/src/pod.rs:140`).

**Drift (E2.27 vs client):** the contract says `join` writes and reads the probe before it confirms (`docs/expectations/step-2.md:92`); the client also deletes the probe, and a failed delete aborts the join before the confirm request is sent (`crates/stratum-node-cli/src/join.rs:322`, `crates/stratum-node-cli/src/join.rs:327`). A pod that accepts a write and a read but refuses the delete can never be confirmed through this client.

**Open:** a `GET` of the operation is not single-use at the controller: two identical signed requests in the same second are one event, and a replayed event is answered 200 again (`docs/evidence/step-2/e2e-build.md:71`), unlike a replayed pod request, which the gate refuses with 401 (`docs/evidence/step-2/e2e-build.md:68`). Nothing in the contract says whether a replayed read of a member's own operation is acceptable.

## FLOW-03.3 The redemption order and its transaction

```mermaid
flowchart TB
    IN["POST redeem, signed, claim body<br/>crates/stratum-controller/src/api/tenant.rs:142"]
    V{"signature and time valid?<br/>crates/stratum-controller/src/api/context.rs:109"}
    V2{"time out of window: valid at the event's<br/>own time and a response stored?<br/>crates/stratum-controller/src/api/context.rs:121"}
    SR{"a response is stored<br/>for this event ID?<br/>crates/stratum-controller/src/api/context.rs:112"}
    STO["return the stored response,<br/>nothing else is checked<br/>crates/stratum-controller/src/api/context.rs:113"]
    CLM{"claim parses, names this node,<br/>the signer and the notice hash?<br/>crates/stratum-controller/src/api/tenant.rs:152"}
    TX["BEGIN IMMEDIATE<br/>crates/stratum-store/src/store.rs:324"]
    SR2{"stored response again,<br/>inside the transaction?<br/>crates/stratum-store/src/membership.rs:524"}
    EM{"signer already holds<br/>a membership?<br/>crates/stratum-store/src/membership.rs:528"}
    IT{"invitations enabled?<br/>crates/stratum-store/src/membership.rs:531"}
    IV{"invitation exists and<br/>names the signer?<br/>crates/stratum-store/src/membership.rs:534"}
    IS{"issued and not expired?<br/>crates/stratum-store/src/membership.rs:539"}
    CAP{"slots used below max_tenants?<br/>crates/stratum-store/src/membership.rs:545"}
    WR["consume invitation, insert member as reserved,<br/>append member.reserved audit record,<br/>store the response under the event ID, commit<br/>crates/stratum-store/src/membership.rs:553"]
    OK["200 operation ID, did, reserved, pod URL"]
    R401["401 refused<br/>crates/stratum-controller/src/api/context.rs:128"]
    RCL["400 or 403, claim refused<br/>crates/stratum-controller/src/api/tenant.rs:114"]
    RM["200 the existing membership,<br/>nothing consumed<br/>crates/stratum-controller/src/api/tenant.rs:189"]
    RD["403 invitations_disabled<br/>crates/stratum-controller/src/api/tenant.rs:129"]
    RU["403 invitation_refused, one body<br/>for everyone but the invitee<br/>crates/stratum-controller/src/api/tenant.rs:130"]
    RI["403 invitation_refused, the invitee is told<br/>expired, revoked or used<br/>crates/stratum-controller/src/api/tenant.rs:133"]
    RC["409 capacity_exhausted,<br/>invitation still issued<br/>crates/stratum-controller/src/api/tenant.rs:136"]
    IN --> V
    V -- "valid" --> SR
    V -- "too old or too far ahead" --> V2
    V -- "any other failure" --> R401
    V2 -- "yes" --> STO
    V2 -- "no" --> R401
    SR -- "yes" --> STO
    SR -- "no" --> CLM
    CLM -- "no" --> RCL
    CLM -- "yes" --> TX --> SR2
    SR2 -- "yes" --> STO
    SR2 -- "no" --> EM
    EM -- "yes" --> RM
    EM -- "no" --> IT
    IT -- "no" --> RD
    IT -- "yes" --> IV
    IV -- "no" --> RU
    IV -- "yes" --> IS
    IS -- "no" --> RI
    IS -- "yes" --> CAP
    CAP -- "no" --> RC
    CAP -- "yes" --> WR --> OK
```

**What it shows.** A resent redemption is answered from the stored response before any freshness, invitation or capacity decision, even when its time is now out of window. A first redemption passes the claim checks outside the store, then runs the invitation and capacity decisions inside one immediate transaction. The four writes are one transaction: the invitation becomes `redeemed`, the member row is inserted `reserved` carrying its provisioning operation ID, the audit record is appended and the response is stored.

**Why it is this way.** E2.5 fixes the order and E2.2 the effects (`docs/expectations/step-2.md:70`, `docs/expectations/step-2.md:67`); the contract change that dropped the redemption challenge makes the signed request the proof of possession and of freshness (`docs/expectations/step-2.md:203`), and the one that moved the stored-response lookup first resolved a contradiction between E2.3 and E2.5 (`docs/expectations/step-2.md:204`). SQLite serialises the immediate transactions, so two racing redemptions for the last slot cannot both pass the capacity count (`crates/stratum-store/src/membership.rs:545`, `docs/expectations/step-2.md:69`).

**Invariant:** every refusal inside the transaction rolls everything back, so a losing racer's invitation stays `issued` (`crates/stratum-store/src/membership.rs:507`, `docs/expectations/step-2.md:69`).

**Invariant:** only the invited identity is told why an invitation fails: an unknown invitation and a wrong signer share one refusal (`crates/stratum-controller/src/api/tenant.rs:130`), and the state-specific refusals are reached only after the signer is confirmed to be the invitee (`crates/stratum-store/src/membership.rs:536`).

**Drift (contract vs code, E2.2):** the contract lists six effects, among them "reserves a slot", "creates the membership as `reserved`" and "records the provisioning operation" (`docs/expectations/step-2.md:67`). The code has no separate slot or operation row: the slot is a count of member rows by state (`crates/stratum-store/src/membership.rs:984`) and the provisioning operation ID is a column of the member row, kept outside the administrator's operation IDs (`crates/stratum-store/src/membership.rs:557`, `crates/stratum-store/src/membership.rs:584`).

**Drift (ADR D03 vs contract):** D03 requires proof of possession through a "signed single-use challenge" (`docs/design/ADR.md:9`); the contract removed the challenge and the code has no challenge route (`docs/expectations/step-2.md:203`, `crates/stratum-controller/src/api/tenant.rs:290`).

## FLOW-03.4 The reconciler, and what cancel and repair share with it

```mermaid
flowchart TB
    A["reconciler task spawned at start<br/>crates/stratum-controller/src/server.rs:614"]
    B["a committed redemption wakes it<br/>crates/stratum-controller/src/api/tenant.rs:184"]
    C["pass: list members, keep the reserved ones<br/>crates/stratum-controller/src/reconcile.rs:99"]
    D{"canonical origin set?<br/>crates/stratum-controller/src/reconcile.rs:115"}
    E["log a warning, no last_error recorded,<br/>retry later<br/>crates/stratum-controller/src/reconcile.rs:116"]
    F["writer lock, one member at a time<br/>crates/stratum-controller/src/reconcile.rs:126"]
    FR{"member read again under the lock:<br/>still reserved?<br/>crates/stratum-controller/src/reconcile.rs:129"}
    G["POST /_admin/provision/pk, admin key header,<br/>once, no redirect<br/>crates/stratum-controller/src/pod.rs:125"]
    H{"status 200 and podUrl equals<br/>origin/pods/pk/?<br/>crates/stratum-controller/src/pod.rs:140"}
    I["mark_provisioned: reserved to provisioned,<br/>one audit record, last_error cleared<br/>crates/stratum-store/src/membership.rs:635"]
    J["bump the directory revision so the<br/>gate learns the member<br/>crates/stratum-controller/src/reconcile.rs:203"]
    K["record last_error on the member row,<br/>not audited<br/>crates/stratum-store/src/membership.rs:668"]
    L["wait doubles from 1 s, capped at 60 s,<br/>then pass again<br/>crates/stratum-controller/src/reconcile.rs:267"]
    M["cancel: same writer lock, then<br/>reserved to cancelled, slot released<br/>crates/stratum-controller/src/api/members.rs:390"]
    N["repair: same writer lock, member read again,<br/>provision again, then repair_member<br/>crates/stratum-controller/src/api/members.rs:437"]
    A --> C
    B --> C
    C --> D
    D -- "no" --> E --> L
    D -- "yes" --> F --> FR
    FR -- "no, skipped" --> C
    FR -- "yes" --> G --> H
    H -- "yes" --> I --> J
    H -- "no" --> K --> L
    L --> C
    M -- "waits for or holds" --> F
    N -- "waits for or holds" --> F
```

**What it shows.** The pod call and the store write are separate steps under one lock. Success records `provisioned` once; failure keeps the last error for the administrator's member list and the tenant's operation, and the delay between passes doubles to a ceiling of 60 s. Cancel and repair take the same lock, so neither runs while a provisioning call is in flight or a backup holds it. The reconciler lists members before it takes the lock, so once it holds the lock it reads each member again and skips one that a cancel or repair has moved on; a failed read retries the pass (`crates/stratum-controller/src/reconcile.rs:127`, `crates/stratum-controller/src/reconcile.rs:148`). Repair likewise reads its member again under the lock (`crates/stratum-controller/src/api/members.rs:438`).

**Why it is this way.** D06 asks for intended changes to be persisted before external effects, reconciled by stable operation ID and retried boundedly (`docs/design/ADR.md:12`). E2.6 and E2.7 fix the URL check, the backoff and the crash case (`docs/expectations/step-2.md:71`, `docs/expectations/step-2.md:72`); the writer lock is E2.22's (`docs/expectations/step-2.md:87`). A pod directory created for a member who is then cancelled stays on disk, unreachable through the gate, until Step 3 (`docs/expectations/step-2.md:105`).

**Invariant:** a crash between the pod call and the store write records the transition once: the next start calls the admin route again, and a member already `provisioned` or `active` is left alone with no second audit record (`crates/stratum-store/src/membership.rs:630`, `crates/stratum-controller/src/reconcile.rs:14`).

**Invariant:** the provisioning call cannot be pointed at another host or redirected: the client uses plain HTTP to the configured upstream, no proxy, no redirects and no pooled connection (`crates/stratum-controller/src/pod.rs:107`).

**Invariant:** no pod call is made for a member cancelled while the call waited for the lock: both the reconciler and repair decide on a read taken under the writer lock (`crates/stratum-controller/src/reconcile.rs:131`, `crates/stratum-controller/src/api/members.rs:438`).

**Invariant:** a provisioning result lands only on the membership it was made for, because `mark_provisioned` requires the member's own operation ID (`crates/stratum-store/src/membership.rs:625`).

**Drift (E2.6 vs code):** the contract says the reconciler shows the last failure to the administrator and to that tenant (`docs/expectations/step-2.md:71`). When members are `reserved` but the canonical origin is not yet set, the reconciler only logs a warning and records nothing on the member (`crates/stratum-controller/src/reconcile.rs:115`, `crates/stratum-controller/src/reconcile.rs:116`), so the member list and the tenant's operation show `reserved` with no `last_error` (`crates/stratum-controller/src/api/members.rs:348`, `crates/stratum-controller/src/api/tenant.rs:210`). The pod call failures that are recorded do show (`crates/stratum-store/src/membership.rs:668`).

**Tension (scope):** E2.25 says repair restores a missing root ACL and leaves an existing one alone (`docs/expectations/step-2.md:90`). Nothing in this code writes an ACL: the behaviour belongs to the pod server's admin route and is stated in a comment (`crates/stratum-controller/src/api/members.rs:401`). It is exercised only against the real pod server (`docs/evidence/step-2/e2e-build.md:31`), and the node reports `degraded` for any pod server version other than the pinned one (`crates/stratum-controller/src/api/public.rs:52`, `crates/stratum-controller/src/pod.rs:25`).

## FLOW-03.5 A quiesced backup

```mermaid
sequenceDiagram
    autonumber
    participant CL as stratum backup<br/>crates/stratum-node-cli/src/session.rs:428
    participant BH as backup handler<br/>crates/stratum-controller/src/api/admin.rs:186
    participant DR as Directory<br/>crates/stratum-controller/src/directory.rs:112
    participant GS as gate state report<br/>crates/stratum-gate/src/directory.rs:268
    participant BK as backup create<br/>crates/stratum-controller/src/backup.rs:239
    participant PA as pod archive write<br/>crates/stratum-controller/src/podarchive.rs:104
    CL->>BH: POST backup, signed, 15 minute allowance (crates/stratum-node-cli/src/session.rs:446)
    BH->>BH: signature, node, recipients, then release the core lock (crates/stratum-controller/src/api/admin.rs:236)
    BH->>BH: claim the one running backup, a second gets 409 (crates/stratum-controller/src/api/admin.rs:253, crates/stratum-controller/src/api/admin.rs:254)
    BH->>BH: take the writer lock, so reconcile, repair and cancel wait (crates/stratum-controller/src/api/admin.rs:255)
    BH->>DR: pause pod writes, new revision (crates/stratum-controller/src/api/admin.rs:257)
    GS->>DR: long poll reports boot ID, applied revision, drained, tainted (crates/stratum-gate/src/poller.rs:44)
    DR->>BH: wait_drained, same gate, applied the pause, not tainted, drained (crates/stratum-controller/src/directory.rs:275, crates/stratum-controller/src/directory.rs:276, crates/stratum-controller/src/directory.rs:279)
    alt no report in 90 s, another boot ID, or tainted
        BH-->>CL: 503 gate_unavailable, nothing written (crates/stratum-controller/src/api/admin.rs:273)
        BH->>DR: resume pod writes, by guard (crates/stratum-controller/src/api/admin.rs:369)
    else gate is drained
        BH->>BK: create from snapshot, signer, pod data dir (crates/stratum-controller/src/api/admin.rs:289)
        BK->>BK: VACUUM INTO the snapshot, read its facts (crates/stratum-controller/src/backup.rs:265, crates/stratum-controller/src/backup.rs:266)
        BK->>PA: tar, zstd and age to the recipients (crates/stratum-controller/src/backup.rs:293)
        BK->>BK: hash four files, sign manifest format 2 (crates/stratum-controller/src/backup.rs:304, crates/stratum-controller/src/backup.rs:313, crates/stratum-controller/src/backup.rs:327)
        BK->>DR: re-check the latest report (crates/stratum-controller/src/backup.rs:335)
        DR-->>BK: same gate, pause applied, drained, untainted? (crates/stratum-controller/src/directory.rs:220)
        alt the gate changed, stopped being drained, or is tainted
            BK->>BK: staging removed by its guard, nothing published (crates/stratum-controller/src/backup.rs:261)
            BH-->>CL: 503 gate_unavailable (crates/stratum-controller/src/api/admin.rs:299)
        else still quiet
            BK->>BK: rename staging into place (crates/stratum-controller/src/backup.rs:339)
            BH->>BH: record backup.created, or discard the directory (crates/stratum-controller/src/api/admin.rs:304)
        end
        BH->>DR: resume pod writes, by guard (crates/stratum-controller/src/api/admin.rs:369)
        BH-->>CL: 200 directory, manifest, checkpoint (crates/stratum-controller/src/api/admin.rs:334)
    end
```

**What it shows.** The administrator's backup holds three things before a byte is copied: the single running-backup flag, the writer lock, and a pause the gate has confirmed. The gate reports `drained` only when writes are paused and no write permit is held, and `tainted` for 60 s after it starts or after a forwarded write ended without an answer (`crates/stratum-gate/src/directory.rs:276`, `crates/stratum-gate/src/directory.rs:277`). Only then does the snapshot and the pod archive happen. Once every file is staged and before the rename publishes the backup, the latest gate report is checked again: it must still come from the gate that drained, have applied the pause or a later revision, and be drained and untainted, or the backup is 503 `gate_unavailable` and its staging directory is removed (`crates/stratum-controller/src/api/admin.rs:242`, `crates/stratum-controller/src/directory.rs:216`). Writes resume when the handler ends on any path.

**Why it is this way.** E2.22 and E2.23 define the sequence and the three failure causes (`docs/expectations/step-2.md:87`, `docs/expectations/step-2.md:88`); the contract change records why pausing the gate alone was not enough, since an abandoned write looked finished and a replacement gate could not be told from the original (`docs/expectations/step-2.md:206`). The 90 s wait is `DRAIN_TIMEOUT` (`crates/stratum-controller/src/directory.rs:30`), and the client allows 15 minutes so it does not report a working node as unreachable (`docs/expectations/step-2.md:217`).

**Invariant:** a write cannot be in flight unseen when the gate reports drained: the gate tests the pause and takes a write permit under one lock (`crates/stratum-gate/src/directory.rs:289`), takes it only once the body is in memory (`crates/stratum-gate/src/handler.rs:457`, `crates/stratum-gate/src/handler.rs:463`) and holds it until the pod server has answered (`crates/stratum-gate/src/directory.rs:318`).

**Invariant:** writes resume on every path out of a backup, because the resume is the drop of a guard created right after the pause (`crates/stratum-controller/src/api/admin.rs:258`, `crates/stratum-controller/src/api/admin.rs:365`).

**Invariant:** a controller crash cannot leave the gate paused: the pause is held in memory only, and a controller that starts again draws a new epoch and starts open (`crates/stratum-controller/src/directory.rs:122`, `crates/stratum-controller/src/directory.rs:126`, `docs/expectations/step-2.md:205`).

**Invariant:** the writer lock is taken before the core lock and never while holding it, which is why the handler releases the core lock before it waits (`crates/stratum-controller/src/server.rs:317`, `crates/stratum-controller/src/api/admin.rs:236`).

**Invariant:** reads are never paused: only a write takes a permit and consults the pause (`crates/stratum-gate/src/handler.rs:392`, `crates/stratum-gate/src/handler.rs:459`).

**Open:** the contract bounds the wait for the drain at 90 s (`docs/expectations/step-2.md:88`), but nothing bounds the pause that follows: writes stay paused through the snapshot, the archive of every pod and the record (`crates/stratum-controller/src/api/admin.rs:257`, `crates/stratum-controller/src/api/admin.rs:304`), and the client's 15 minute allowance (`crates/stratum-node-cli/src/session.rs:45`) is a limit on the client's wait that the handler has no counterpart for. Is an unbounded write pause acceptable for a node whose pods can be large?

**Invariant:** no backup is published if a gate change, a taint or the end of the drain was reported between the drain and the end of the archive: the re-check runs after the last file is synced and before the rename (`crates/stratum-controller/src/backup.rs:332`, `crates/stratum-controller/src/backup.rs:335`, `crates/stratum-controller/src/backup.rs:339`).

**Debt:** the re-check reads the latest report the controller holds (`crates/stratum-controller/src/directory.rs:221`). A gate that drained and then died during the archive, replaced by one that has not yet polled, still looks drained and clean, so that backup is published (`docs/evidence/step-2/review-fixes-controller.md:41`). The drained gate held no write permit when it reported (`crates/stratum-gate/src/directory.rs:276`).

**Open:** a gate that started within the last 60 s is `tainted`, so every backup in a gate's first minute fails with 503 (`crates/stratum-gate/src/directory.rs:23`, `crates/stratum-gate/src/directory.rs:277`); the contract states the rule (`docs/expectations/step-2.md:88`). Is a gate that restarts repeatedly, and so is never untainted for long, a state in which no backup can succeed by design?

## FLOW-03.6 What a backup with pods holds

```mermaid
flowchart TB
    S["staging directory, then the Step 1 files<br/>crates/stratum-controller/src/backup.rs:259"]
    W["walk the pod data directory in name order,<br/>never following links<br/>crates/stratum-controller/src/podarchive.rs:146"]
    T{"entry is a directory<br/>or a regular file?<br/>crates/stratum-controller/src/podarchive.rs:163"}
    BAD["backup fails, nothing published<br/>crates/stratum-controller/src/podarchive.rs:183"]
    CNT{"more than 1,000,000 entries?<br/>crates/stratum-controller/src/podarchive.rs:194"}
    ENC["tar, zstd, age to the backup recipients,<br/>file name pods.tar.zst.age<br/>crates/stratum-controller/src/podarchive.rs:109"]
    FACTS["entry and byte counts of what was written<br/>crates/stratum-controller/src/podarchive.rs:54"]
    HASH["hash and size four files,<br/>pod archive last<br/>crates/stratum-controller/src/backup.rs:302"]
    MAN["manifest format 2 with pod_archive,<br/>signed by the node key<br/>crates/stratum-controller/src/backup.rs:311"]
    CLI["client reads format 1 and 2 and checks<br/>the file list and the pod facts<br/>crates/stratum-node-cli/src/session.rs:742"]
    RST["restore requires format and pod facts<br/>to agree before it unpacks<br/>crates/stratum-controller/src/restore.rs:335"]
    S --> W --> T
    T -- "no" --> BAD
    T -- "yes" --> CNT
    CNT -- "yes" --> BAD
    CNT -- "no" --> ENC --> FACTS --> HASH --> MAN
    MAN --> CLI
    MAN --> RST
```

**What it shows.** A node with pods adds one file to the backup directory and one member to the manifest. The archive is a stream of tar, zstd and `age`, written while the gate is drained, and the manifest the node signs lists the archive's hash and size and the exact entry and byte counts that restore will enforce.

**Why it is this way.** A backup of memberships without their pods would restore to a node that looks whole and is not, and a plain archive of every tenant's data would contradict D08 and D14 (`docs/expectations/step-2.md:200`, `docs/design/ADR.md:14`, `docs/design/ADR.md:46`). The manifest format moved to 2 so the pod archive is covered by the signature (`docs/expectations/step-2.md:216`).

**Invariant:** backup never writes an archive that restore would refuse for size: more than 1,000,000 entries fails the backup instead (`crates/stratum-controller/src/podarchive.rs:196`, `crates/stratum-controller/src/podarchive.rs:35`).

**Invariant:** a file that shrinks while it is archived cannot yield a malformed entry: the reader is bound to the size read when the file was opened and fails if the file ends sooner (`crates/stratum-controller/src/podarchive.rs:176`, `crates/stratum-controller/src/podarchive.rs:222`).

**Invariant:** a node without pods keeps the Step 1 format 1 unchanged, and a manifest is consistent only if its version and its `pod_archive` member agree (`crates/stratum-controller/src/backup.rs:313`, `crates/stratum-controller/src/restore.rs:335`).

**Debt:** a symbolic link, socket or FIFO anywhere in the pod data directory makes every backup fail (`crates/stratum-controller/src/podarchive.rs:183`); the failure is deliberate so every backup can be restored (`crates/stratum-controller/src/podarchive.rs:7`), and nothing in the node removes such an entry that arrives by some other route.

**Drift (doc comment vs code):** the `format_version` field is documented as "always" the Step 1 version (`crates/stratum-controller/src/backup.rs:102`), while the code writes version 2 whenever a pod archive is present (`crates/stratum-controller/src/backup.rs:313`).

## FLOW-03.7 Offline restore of state and pods

```mermaid
flowchart TB
    S["stratumd restore, node, gate and pod server stopped<br/>crates/stratum-controller/src/main.rs:238"]
    D1{"state directory absent or empty,<br/>its parent exists?<br/>crates/stratum-controller/src/restore.rs:251"}
    D2{"pod data destination a directory itself, not a link;<br/>stale staging removed; then empty?<br/>crates/stratum-controller/src/restore.rs:612"}
    D3{"backup is exactly the Step 1 files<br/>and at most the pod archive?<br/>crates/stratum-controller/src/restore.rs:279"}
    D4{"pod archive present and<br/>a pod data directory given?<br/>crates/stratum-controller/src/restore.rs:411"}
    ST["stage every file with race-checked opens, check<br/>manifest signature, file list, sizes, hashes<br/>crates/stratum-controller/src/restore.rs:506"]
    KY{"key decrypts and is the expected node?<br/>crates/stratum-controller/src/restore.rs:430"}
    SN{"snapshot node, audit tail, head revision<br/>and configuration match the manifest?<br/>crates/stratum-controller/src/restore.rs:738"}
    MB{"no pod archive but members in the snapshot?<br/>crates/stratum-controller/src/restore.rs:440"}
    XP["unpack the pod archive into a staging directory<br/>inside the pod data directory, see FLOW-03.8<br/>crates/stratum-controller/src/restore.rs:454"]
    FN["staged state: database, key, challenges expired,<br/>node.restored appended, configuration projected<br/>crates/stratum-controller/src/restore.rs:464"]
    CM["commit: rename pod entries in, then the state directory;<br/>any failure after the first rename removes the pod entries<br/>crates/stratum-controller/src/restore.rs:685"]
    OK["exit 0, or exit 3 if only the final directory<br/>sync failed<br/>crates/stratum-controller/src/main.rs:264"]
    RF["refused, exit 1, staging removed<br/>crates/stratum-controller/src/main.rs:266"]
    S --> D1
    D1 -- "no" --> RF
    D1 -- "yes" --> D2
    D2 -- "no" --> RF
    D2 -- "yes" --> D3
    D3 -- "no" --> RF
    D3 -- "yes" --> D4
    D4 -- "no" --> RF
    D4 -- "yes" --> ST --> KY
    KY -- "no" --> RF
    KY -- "yes" --> SN
    SN -- "no" --> RF
    SN -- "yes" --> MB
    MB -- "yes" --> RF
    MB -- "no" --> XP --> FN --> CM --> OK
```

**What it shows.** Everything is validated on copies before anything is installed: the store, the keystore and the pod archive each in staging, with the destination checked first. The pod entries are renamed into the pod data directory, then the state directory is renamed into place. Any failure after the first pod rename, whether another rename, removing the empty staging directory, syncing the pod data directory or installing the state, removes every pod entry already installed and syncs the directory again, both best effort (`crates/stratum-controller/src/restore.rs:644`, `crates/stratum-controller/src/restore.rs:653`, `crates/stratum-controller/src/restore.rs:701`, `crates/stratum-controller/src/restore.rs:662`).

**Why it is this way.** E2.24 requires restore with everything stopped, validation in staging before any install, an empty destination and all-or-nothing installation (`docs/expectations/step-2.md:89`); the contract change gives the reason: the node mounts pod data read-only, so only a one-off service with the others stopped can write it (`docs/expectations/step-2.md:207`). The pod archive is staged inside the pod data directory so installing it is a rename even when that directory is a volume's mount point (`crates/stratum-controller/src/restore.rs:380`), and the state directory must not itself be a mount point for the same reason (`docs/expectations/step-2.md:220`).

**Invariant:** a backup with no pod archive restores only if its snapshot holds no members, and a backup with one needs a pod data directory (`crates/stratum-controller/src/restore.rs:440`, `crates/stratum-controller/src/restore.rs:411`).

**Invariant:** the restored node expires every outstanding challenge and records `node.restored`, while keeping the replay table, because only the challenge table is cleared (`crates/stratum-controller/src/restore.rs:781`, `crates/stratum-store/src/store.rs:570`).

**Tension (scope):** the contract says restore installs all parts or none (`docs/expectations/step-2.md:207`). The code undoes the pod entries when the state rename fails (`crates/stratum-controller/src/restore.rs:699`), but a crash between the two renames leaves the pod entries installed and the state directory absent, and a second run then refuses because the pod data directory is no longer empty (`crates/stratum-controller/src/restore.rs:694`, `crates/stratum-controller/src/restore.rs:698`, `crates/stratum-controller/src/restore.rs:620`).

**Tension (scope):** the contract says a failed restore leaves every destination untouched (`docs/expectations/step-2.md:89`). Before it checks emptiness, the code deletes any directory in the pod data destination named like its own staging directory (`crates/stratum-controller/src/restore.rs:617`); only an interrupted restore's leftovers match, but the removal happens before any validation has passed.

**Invariant:** nothing is listed or removed through a pod data destination that is a symbolic link: it is refused as not empty before the stale-staging removal runs (`crates/stratum-controller/src/restore.rs:613`, `crates/stratum-controller/src/restore.rs:615`, `crates/stratum-controller/src/restore.rs:617`).

**Open:** nothing in `stratumd restore` checks that the node, gate and pod server are stopped; the contract and the doc comment state it as a procedure (`docs/expectations/step-2.md:89`, `crates/stratum-controller/src/restore.rs:375`), and the deployment relies on the one-off service running while the other three are stopped (`docs/expectations/step-2.md:180`).

**Open:** nothing refuses a state directory that is a mount point before the work is done: the check only looks for an absent or empty directory (`crates/stratum-controller/src/restore.rs:251`), so the failure the contract warns of (`docs/expectations/step-2.md:220`) would surface at the final rename (`crates/stratum-controller/src/restore.rs:728`), after the archive has been unpacked.

**Debt:** a crash during restore leaves its staging directory beside the state directory, and only the pod-side leftover is removed by the next run (`crates/stratum-controller/src/restore.rs:415`, `crates/stratum-controller/src/restore.rs:587`).

## FLOW-03.8 What the pod archive may not contain

```mermaid
flowchart TB
    IN["archive stream: age decrypt, then zstd, then tar<br/>crates/stratum-controller/src/podarchive.rs:267"]
    WIN["zstd window larger than 2 to the 27 bytes<br/>crates/stratum-controller/src/podarchive.rs:271"]
    CNT["more entries than the smaller of the manifest<br/>count and 1,000,000<br/>crates/stratum-controller/src/podarchive.rs:274"]
    PTH["absolute path, empty path, or a . or .. component<br/>crates/stratum-controller/src/podarchive.rs:231"]
    DUP["a name seen before<br/>crates/stratum-controller/src/podarchive.rs:288"]
    TYP["entry is not a regular file or directory:<br/>link, FIFO, device, sparse, extension<br/>crates/stratum-controller/src/podarchive.rs:334"]
    BYT["file bytes beyond what the manifest states<br/>crates/stratum-controller/src/podarchive.rs:313"]
    EXC["file created exclusively, mode 0600,<br/>never following a link<br/>crates/stratum-controller/src/podarchive.rs:317"]
    FIN["entry and byte totals equal the manifest?<br/>crates/stratum-controller/src/podarchive.rs:337"]
    TRL["after the tar, at most 10,240 bytes, all zero,<br/>read to the end so the last chunk is authenticated<br/>crates/stratum-controller/src/podarchive.rs:346"]
    REF["archive refused, staging removed,<br/>destinations untouched<br/>crates/stratum-controller/src/restore.rs:420"]
    IN --> WIN --> CNT --> PTH --> DUP --> TYP --> BYT --> EXC --> FIN --> TRL
    WIN -. "refuse" .-> REF
    CNT -. "refuse" .-> REF
    PTH -. "refuse" .-> REF
    DUP -. "refuse" .-> REF
    TYP -. "refuse" .-> REF
    BYT -. "refuse" .-> REF
    FIN -. "refuse on mismatch" .-> REF
    TRL -. "refuse if longer or not zero" .-> REF
```

**What it shows.** The archive is treated as hostile even though its hash is covered by the signed manifest. Each entry is tested in the order drawn, and any failure refuses the whole archive; the checks are the contract's list: only regular files and directories, no path leaving the directory, no repeated name, no more entries than 1,000,000 or than the manifest states, no more bytes than the manifest states.

**Why it is this way.** E2.24 names the refusals and the two ceilings (`docs/expectations/step-2.md:89`). Reading to the end matters because an encrypted stream authenticates its final chunk only when it is read (`crates/stratum-controller/src/podarchive.rs:340`). The read after the tar is bounded to one tar record of zero padding, the most a tar writer adds after its end marker, so a hostile stream cannot make restore decompress without limit past the last entry (`crates/stratum-controller/src/podarchive.rs:45`, `crates/stratum-controller/src/podarchive.rs:350`).

**Invariant:** nothing an archive entry says can place a file outside the staging directory: paths are rebuilt from normal components only, and files are created with `create_new` and `O_NOFOLLOW` (`crates/stratum-controller/src/podarchive.rs:235`, `crates/stratum-controller/src/podarchive.rs:319`, `crates/stratum-controller/src/podarchive.rs:321`).

**Invariant:** a hostile frame cannot demand unbounded memory: the zstd window is capped at 2 to the 27 bytes, set explicitly (`crates/stratum-controller/src/podarchive.rs:43`, `crates/stratum-controller/src/podarchive.rs:271`), and the encrypted file is bounded to 4 TiB before it is copied (`crates/stratum-controller/src/restore.rs:40`, `crates/stratum-controller/src/restore.rs:315`).

## FLOW-03.9 verify-restore with pods

```mermaid
flowchart TB
    S["stratumd verify-restore<br/>crates/stratum-controller/src/main.rs:268"]
    K{"keystore loads for the expected node?<br/>crates/stratum-controller/src/restore.rs:905"}
    P{"restored key signs a fresh 32 byte challenge<br/>and the proof verifies?<br/>crates/stratum-controller/src/restore.rs:907"}
    M{"backup manifest is signed by the expected node?<br/>crates/stratum-controller/src/restore.rs:926"}
    N{"store records the expected node?<br/>crates/stratum-controller/src/restore.rs:934"}
    A{"audit chain extends the manifest checkpoint?<br/>crates/stratum-controller/src/restore.rs:937"}
    GV{"pod data directory given?<br/>crates/stratum-controller/src/restore.rs:954"}
    NP{"backup has a pod archive, or the store has<br/>a provisioned or active member?<br/>crates/stratum-controller/src/restore.rs:955"}
    RQ["refused: pass --pod-data-dir<br/>crates/stratum-controller/src/restore.rs:956"]
    PD{"every provisioned or active member has<br/>pods/pk as a directory and pods/pk.acl as a file?<br/>crates/stratum-controller/src/restore.rs:964"}
    OK["verified, backup checkpoint, current checkpoint<br/>crates/stratum-controller/src/main.rs:282"]
    RF["verify-restore failed, exit 1<br/>crates/stratum-controller/src/main.rs:281"]
    S --> K
    K -- "no" --> RF
    K -- "yes" --> P
    P -- "no" --> RF
    P -- "yes" --> M
    M -- "no" --> RF
    M -- "yes" --> N
    N -- "no" --> RF
    N -- "yes" --> A
    A -- "no" --> RF
    A -- "yes" --> GV
    GV -- "yes" --> PD
    GV -- "no" --> NP
    NP -- "yes" --> RQ --> RF
    NP -- "no" --> OK
    PD -- "no" --> RF
    PD -- "yes" --> OK
```

**What it shows.** Step 1's checks, then the Step 2 addition: for every member in a state the gate would admit, the pod directory and the root ACL must exist in the pod data directory. The check is existence only: a directory, and a regular file named `<pk>.acl` (`crates/stratum-controller/src/restore.rs:966`, `crates/stratum-controller/src/restore.rs:968`). Without `--pod-data-dir`, verification succeeds only when there is nothing to check: the manifest has no pod archive and the restored store holds no `provisioned` or `active` member (`crates/stratum-controller/src/restore.rs:889`, `crates/stratum-controller/src/main.rs:109`).

**Why it is this way.** A backup holding memberships without their pods would restore to a node that looks whole and is not (`docs/expectations/step-2.md:200`), so E2.24 makes `verify-restore` look for each pod directory and root ACL, and refuse to report success without the pod data directory when there are pods (`docs/expectations/step-2.md:89`). The membership states that need a pod are the two the gate admits (`crates/stratum-controller/src/api/gate.rs:145`).

**Invariant:** `reserved` and `cancelled` members are skipped, because the gate admits neither (`crates/stratum-controller/src/restore.rs:946`, `crates/stratum-controller/src/api/gate.rs:145`).

**Invariant:** a restore with pods can never be reported verified without its pods being looked at: a missing `--pod-data-dir` is refused whenever either the manifest or the store shows pods (`crates/stratum-controller/src/restore.rs:955`, `crates/stratum-controller/src/restore.rs:956`).

**Open:** the check proves a root ACL file exists, not that it grants the owner control, and a missing ACL is the failure that locks an owner out (`docs/expectations/step-2.md:196`, `crates/stratum-controller/src/restore.rs:968`). Is existence the intended bar for a restore proof?

## FLOW-03.10 The deployment the contract specifies

> **Superseded** by FLOW-03.11 at ac0750d (frozen at 9137098).

```mermaid
flowchart TB
    HOST["the host's loopback address<br/>docs/expectations/step-2.md:180"]
    NEG["edge network for the gate: carries only the published port,<br/>address masquerading off<br/>docs/expectations/step-2.md:180"]
    NEN["edge network for the node: carries only the published port,<br/>address masquerading off<br/>docs/expectations/step-2.md:180"]
    GATE["gate service<br/>read-only, UID and GID 65532, capabilities dropped<br/>docs/expectations/step-2.md:180"]
    NODE["node service, stratumd<br/>read-only, UID and GID 65532, capabilities dropped<br/>docs/expectations/step-2.md:180"]
    POD["pod service, the pod server<br/>read-only, UID and GID 65532, capabilities dropped<br/>docs/expectations/step-2.md:180"]
    NGP["gate-pod network, internal<br/>docs/expectations/step-2.md:180"]
    NNP["node-pod network, internal<br/>docs/expectations/step-2.md:180"]
    RUN["run volume: tenant.sock and gate.sock, mode 0600<br/>docs/expectations/step-2.md:163"]
    CTL["control volume: canonical-origin and admin-key<br/>docs/expectations/step-2.md:174"]
    PDV["pod data volume, owned by the pod service<br/>docs/expectations/step-2.md:180"]
    STV["state volume<br/>docs/expectations/step-2.md:180"]
    RST["restore service, behind a Compose profile,<br/>runs stratumd restore once, the other three stopped<br/>docs/expectations/step-2.md:180"]
    HOST -- "port 7461" --> NEG --> GATE
    HOST -- "port 7460" --> NEN --> NODE
    GATE --> NGP --> POD
    NODE --> NNP --> POD
    GATE -- "read-only" --> RUN
    NODE -- "binds the sockets" --> RUN
    NODE -- "read-write" --> CTL
    POD -- "read-only" --> CTL
    POD -- "read-write" --> PDV
    NODE -- "read-only" --> PDV
    NODE -- "holds the store and key" --> STV
    RST -- "writable" --> STV
    RST -- "writable" --> PDV
```

**What it shows.** Three services and a one-off, four networks each joining two ends, and four volumes. The gate and the node share no network; they meet only in the run volume, which the gate mounts read-only. The pod service alone owns the pod data volume, the node mounts it read-only, and the restore service is, besides the pod service, the only one that writes the pod data volume. Both published ports bind the host's loopback address, and each can be overridden so a second project can run beside the first. The pod service publishes nothing.

**Why it is this way.** The four narrow networks replace one shared internal network because on the shared network the gate could reach the administrator API, and with a writable socket mount it could remove the controller's sockets (`docs/expectations/step-2.md:215`). The control volume is shared read-only with the pod service so the admin key reaches the pod server and never the gate (`docs/expectations/step-2.md:83`, `docs/expectations/step-2.md:198`). The origin is reached on loopback in Step 2 because public access was parked on 4 December (`docs/expectations/step-2.md:190`).

**Invariant:** the node refuses to start with a control directory the pod archive or a backup would contain, so the admin key cannot enter either (`crates/stratum-controller/src/server.rs:647`, `docs/expectations/step-2.md:198`).

**Invariant:** inside the container the node listens on a non-loopback interface only when told the namespace is private, and requests must still name a loopback `Host` (`crates/stratum-controller/src/main.rs:54`, `crates/stratum-controller/src/main.rs:56`).

**Open:** this panel is the contract's statement and is not checked against a deployment file; the contract's own test for it is the trial run on the target host, with its output kept under `docs/evidence/step-2/` (`docs/expectations/step-2.md:94`). Whether the shipped Compose project matches each mount mode and network above is not established here.

## FLOW-03.11 The deployment as shipped

```mermaid
flowchart TB
    HOST["the host's loopback address only,<br/>each port overridable<br/>deploy/compose.yml:61, :94"]
    NEG["gate-edge: carries only the published port,<br/>address masquerading off<br/>deploy/compose.yml:193"]
    NEN["node-edge: carries only the published port,<br/>address masquerading off<br/>deploy/compose.yml:196"]
    GATE["gate service<br/>read-only, UID and GID 65532, capabilities dropped<br/>deploy/compose.yml:77, :26"]
    NODE["node service, stratumd serve<br/>read-only, UID and GID 65532, capabilities dropped<br/>deploy/compose.yml:37, :26"]
    POD["pod service, the launcher then the pod server<br/>read-only, UID and GID 65532, capabilities dropped<br/>deploy/compose.yml:104, :26"]
    NGP["gate-pod network, internal<br/>deploy/compose.yml:189"]
    NNP["node-pod network, internal<br/>deploy/compose.yml:191"]
    RUN["run volume: tenant.sock and gate.sock<br/>deploy/compose.yml:171"]
    CTL["control volume: canonical-origin and admin-key<br/>deploy/compose.yml:172"]
    PDV["pods volume<br/>deploy/compose.yml:173"]
    STV["state volume, also the default backup directory<br/>deploy/compose.yml:170"]
    RST["restore service, profile restore, no network,<br/>runs stratumd restore once<br/>deploy/compose.yml:136"]
    INP["backup and age identity,<br/>a host directory bound read-only<br/>deploy/compose.yml:162"]
    HOST -- "port 7461" --> NEG --> GATE
    HOST -- "port 7460" --> NEN --> NODE
    GATE --> NGP --> POD
    NODE --> NNP --> POD
    GATE -- "read-only" --> RUN
    NODE -- "binds the sockets" --> RUN
    NODE -- "read-write" --> CTL
    POD -- "read-only" --> CTL
    POD -- "read-write" --> PDV
    NODE -- "read-only" --> PDV
    NODE -- "holds the store and key" --> STV
    RST -- "writable" --> STV
    RST -- "writable" --> PDV
    INP -- "read-only" --> RST
```

**What it shows.** The Compose project in `deploy/compose.yml`, which matches the contract's deployment paragraph mount for mount and network for network (`docs/expectations/step-2.md:180`). Three services and a one-off, four networks each joining two ends, and four volumes. The gate and the node share no network; they meet only in the run volume, which the gate mounts read-only (`deploy/compose.yml:99`, `deploy/compose.yml:182`). The pod service mounts the pods volume read-write and the control volume read-only (`deploy/compose.yml:124`, `deploy/compose.yml:125`); the node mounts the pods volume read-only (`deploy/compose.yml:72`). Every service shares one hardening block: UID and GID 65532, a read-only root, every capability dropped, no new privileges and a `/tmp` in memory (`deploy/compose.yml:26`, `deploy/compose.yml:31`, `deploy/compose.yml:33`). The restore service is behind a profile so `up` never starts it, has no network at all, and reads its backup and identity from a host directory bound read-only that Compose will not create (`deploy/compose.yml:138`, `deploy/compose.yml:146`, `deploy/compose.yml:165`, `deploy/compose.yml:167`). No service depends on another: each waits for what it needs, so stopping the node leaves the gate and the pod server running (`deploy/compose.yml:19`).

**Why it is this way.** The four narrow networks replace one shared internal network because on the shared network the gate could reach the administrator API, and with a writable socket mount it could remove the controller's sockets (`docs/expectations/step-2.md:215`). The control volume is shared read-only with the pod service so the admin key reaches the pod server and never the gate (`docs/expectations/step-2.md:83`, `docs/expectations/step-2.md:198`). The origin is reached on loopback in Step 2 because public access was parked on 4 December (`docs/expectations/step-2.md:190`).

**Invariant:** the gate has no mount that holds the pod admin key, the state or pod data: its only volume is the run volume, read-only (`deploy/compose.yml:95`, `deploy/compose.yml:99`).

**Invariant:** the pod server publishes no port and sits only on the two internal networks (`deploy/compose.yml:7`, `deploy/compose.yml:127`, `deploy/compose.yml:128`, `deploy/compose.yml:190`, `deploy/compose.yml:192`).

**Invariant:** both published ports bind `127.0.0.1` (`deploy/compose.yml:61`, `deploy/compose.yml:94`).

**Invariant:** the node refuses to start with a control directory the pod archive or a backup would contain, so the admin key cannot enter either (`crates/stratum-controller/src/server.rs:647`, `docs/expectations/step-2.md:198`).

**Invariant:** inside the container the node listens on a non-loopback interface only because the Compose file says the namespace is private, and requests must still name a loopback `Host` (`deploy/compose.yml:51`, `crates/stratum-controller/src/main.rs:54`, `crates/stratum-controller/src/main.rs:56`).
