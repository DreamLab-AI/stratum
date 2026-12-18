---
id: WK-01
title: Applications, installations and grants
area: work
governing: [docs/guides/pod-applications.md, docs/design/extensions.md, docs/design/ADR.md]
adrs: [D05, D20]
sources:
  - crates/stratum-node-core/src/manifest.rs
  - crates/stratum-node-core/src/installations.rs
  - crates/stratum-node-core/src/grant.rs
  - crates/stratum-controller/src/api/installations.rs
  - crates/stratum-controller/src/api/installations/sidecar.rs
  - crates/stratum-controller/src/api/catalogue.rs
  - crates/stratum-controller/src/work/enforce.rs
  - crates/stratum-controller/src/keysync.rs
  - crates/stratum-controller/src/server.rs
  - crates/stratum-store/src/application.rs
  - crates/stratum-store/src/installation.rs
  - crates/stratum-store/src/app_key.rs
  - crates/stratum-controller/src/convert.rs
verified_commit: 6c5f77fa606da742a674e976cf36ec89feaf80cd
---
## For developers

An application is an operator-approved package: one image, identified by its digest, and a manifest that names the pod containers it may touch, the workspace it may be given and its limits (`crates/stratum-node-core/src/manifest.rs:821`). A member makes an installation of an approved application. The installation gets its own application key, an identity that is not the member's, and an offered grant: one Turtle access rule per container, for that key in that member's pod (`crates/stratum-node-core/src/grant.rs:108`). Nothing is effective until the member consents to the hash of the offered grant. Consent enables the key (`crates/stratum-store/src/installation.rs:1410`).

Three records carry the state, and each has its own small machine: the application (`approved`, `withdrawn`, `disabled`), the installation (`pending_consent`, `active`, `withdrawn`, `removed`) and each grant row (`offered`, `consented`, `withdrawn`, `cleanup_reported`) (`crates/stratum-node-core/src/installations.rs:220`, `crates/stratum-node-core/src/installations.rs:252`, `crates/stratum-node-core/src/installations.rs:283`). The key is a fourth record with a set of disable reasons (`crates/stratum-store/src/app_key.rs:35`). Every mutation carries an operation id and is replayed from its stored answer, which is how a resent request is safe.

Not covered: how a job or sidecar then runs (WK-02 to WK-04, held), the proxy the application's code talks through (WK-06), and the egress and secret parts of consent (WK-07). The signer is a separate process and is treated here as the thing that makes, disables and destroys keys.

## For the business

The operator decides which programs may exist on the node by approving a specific build of each. A member then chooses to install one. Before anything runs, the member's own client shows exactly which folders of their pod the program would be allowed to read or write, and the member agrees to that exact text. The program gets its own identity, so its access can be removed without touching the member's own.

Withdrawing a program, or the operator switching it off, cuts its access at once on the node. The member's client then removes the access rules from the pod and reports back, and the node records that report. The node does not read the pod to check it.

## WK-01.1 Application to installation to grant

```mermaid
classDiagram
    class Application {
        id
        name
        version
        image_id
        manifest_json
        state approved or withdrawn or disabled
    }
    class Installation {
        id
        owner member
        state pending_consent or active or withdrawn or removed
        workspace_mode
        schedule
    }
    class AppKey {
        pk
        key_rev
        enabled
        reasons set
        destroy_pending
        destroyed
    }
    class GrantRecord {
        container path
        turtle
        sha256
        state offered or consented or withdrawn or cleanup_reported
    }
    Application "1" --> "0..*" Installation : approved for
    Installation "1" --> "0..1" AppKey : owns one
    Installation "1" --> "1..8" GrantRecord : offers one per container
```

**What it shows.** An application has many installations, one per member choice. Each installation owns at most one application key and one grant row per container the manifest names, between one and eight (`crates/stratum-node-core/src/manifest.rs:1532`). The member limit on installations is checked in the same transaction that makes the row (`crates/stratum-store/src/installation.rs:1065`).

**Why it is this way.** The key belongs to the installation, not to the application, so that withdrawing one member's installation never touches another's, and the application-wide emergency stop can still reach every key through the installations (`crates/stratum-store/src/application.rs:549`). The grant rows are stored as rendered Turtle and a hash so that consent compares like with like.

**Debt:** the application state enum is defined twice, in `stratum-node-core` and in `stratum-store`, with the same three members and the same names (`crates/stratum-node-core/src/installations.rs:220`, `crates/stratum-store/src/application.rs:49`). A name conversion and a parity test hold them together (`crates/stratum-controller/src/convert.rs:82`, `crates/stratum-controller/src/convert.rs:526`), but the test's store-side list is written by hand, so a store variant added without updating it is caught only at run time.

## WK-01.2 Approve and install

```mermaid
sequenceDiagram
    autonumber
    actor OP as operator
    actor MB as member client
    participant C as controller
    participant R as runner
    participant G as signer
    participant S as store
    OP->>C: POST applications with manifest, signed
    C->>C: validate manifest against job ceilings
    C->>R: ask whether the image is present
    R-->>C: present, no volumes
    C->>S: approve application, state approved
    MB->>C: POST installations
    C->>S: make installation row, no key yet
    C->>G: create key for installation, owner, generation
    G-->>C: public key
    C->>C: render offered grant for that key
    C->>S: attach key and grant rows together
    C-->>MB: installation id, app did, offered grant
    MB->>MB: read back every container, recompute the hash
    MB->>C: POST consent with grant hash, read_back true
    C->>S: compare hash, state active, rows consented, enable key
    C-->>MB: state active
```

**What it shows.** Approval is the operator's, and it needs the runner to say the image is present and declares no volume (`crates/stratum-controller/src/api/catalogue.rs:159`, `crates/stratum-controller/src/api/catalogue.rs:169`). Installation is the member's, in two commits: the row first, then the signer's key and the grant rows together (`crates/stratum-controller/src/api/installations.rs:629`, `crates/stratum-controller/src/api/installations.rs:716`). Consent must say `read_back` is true and name the grant hash (`crates/stratum-controller/src/api/installations.rs:924`); a mismatch is refused (`crates/stratum-store/src/installation.rs:1331`).

**Why it is this way.** The key does not exist before the installation row, and the signer call cannot sit inside a database transaction. So the row is committed with no key, and a resend, or a server start, finishes every installation still without one (`crates/stratum-controller/src/api/installations.rs:786`). If the signer made a key but recording it failed, the key reconcile destroys it later (`crates/stratum-controller/src/api/installations.rs:768`).

**Invariant:** the grant text is rendered by one function that the controller and the client both run, so the hash the client recomputes is the hash the controller stored (`crates/stratum-node-core/src/grant.rs:166`).

**Invariant:** nothing is stored when approval is refused: the manifest is validated, then the image asked for, then the egress approval checked, and only then is the application recorded (`crates/stratum-controller/src/api/catalogue.rs:152`, `crates/stratum-controller/src/api/catalogue.rs:216`).

## WK-01.3 Grant revocation

```mermaid
stateDiagram-v2
    [*] --> offered: installation key attached
    offered --> consented: member consents to the hash
    offered --> withdrawn: installation withdrawn
    consented --> withdrawn: installation withdrawn
    withdrawn --> cleanup_reported: client reports ACL removed and read back
    cleanup_reported --> [*]
```

**What it shows.** A grant row is the node's record of what the member's client has said, signed, at one time. It is not an observation of the pod (`crates/stratum-node-core/src/installations.rs:283`). Withdrawal moves every `offered` or `consented` row to `withdrawn`, which is the cleanup list; the client later reports each container it has cleaned, one or several per call, and the row becomes `cleanup_reported` (`crates/stratum-store/src/installation.rs:1555`, `crates/stratum-controller/src/api/installations.rs:1389`).

**Why it is this way.** The node holds no credential for the member's pod ACLs, so it cannot remove a grant itself. What it can do at once is stop the key: the withdrawal adds the `withdrawal` reason, revokes every live lease and cancels pending jobs in one transaction (`crates/stratum-store/src/installation.rs:1555`). The reply to the member is `enforcing`, because the signer and the containers are stopped afterwards by a worker (`crates/stratum-controller/src/api/installations.rs:1331`).

**Invariant:** a cleanup report is refused unless the client asserts `read_back: true` (`crates/stratum-controller/src/api/installations.rs:1399`); the node cannot verify the read-back itself (see the Open below).

**Open:** whether the pod's ACL has in fact been removed is not known to the node. The grant record says only that the client reported it, and no cited code reads the ACL from the pod afterwards (`crates/stratum-node-core/src/installations.rs:283`).

## WK-01.4 Manifest and pod containers

```mermaid
flowchart LR
    M["Manifest<br/>crates/stratum-node-core/src/manifest.rs:821"] --> P["profile<br/>job or sidecar"]
    M --> CG["containers, 1 to 8<br/>path, modes, operations"]
    M --> W["workspace<br/>none, read or write"]
    M --> L["limits and max_body_bytes"]
    M --> SC["schedule bounds<br/>optional"]
    M --> SE["secrets and egress<br/>optional, WK-07"]
    CG --> RC["render_container<br/>crates/stratum-node-core/src/grant.rs:108"]
    RC --> T["Turtle rule:<br/>agent is the app key,<br/>default is the container,<br/>modes Read or Write"]
    T --> H["sha256 of the text"]
    H --> OG["offered grant<br/>one hash over all containers"]
```

**What it shows.** The manifest has a profile, one to eight container grants, a workspace ceiling, limits, optional schedule bounds and optional secret and egress declarations (`crates/stratum-node-core/src/manifest.rs:821`). Each container grant is a path, modes (`Read` or `Read, Write`) and the HTTP operations allowed on and below it (`crates/stratum-node-core/src/manifest.rs:657`). The rendered rule names the application key as agent and the container as default, so it covers everything below it (`crates/stratum-node-core/src/grant.rs:108`).

**Why it is this way.** The pod proxy (WK-06) enforces the operations, and the ACL enforces the modes. The two are separate controls over the same container list. The combined hash is over the per-container texts in manifest order, joined by a blank line (`crates/stratum-node-core/src/grant.rs:70`).

**Invariant:** the manifest declares egress and secrets but declaring grants nothing. The administrator approves the class, the node switches it on and the member consents (`crates/stratum-node-core/src/manifest.rs:853`).

## WK-01.5 Application key lifecycle

```mermaid
stateDiagram-v2
    [*] --> Disabled: key made, revision 1
    Disabled --> Enabled: consent, reason set empty
    Enabled --> Disabled: add a reason
    Disabled --> Disabled: add or clear a reason
    Disabled --> DestroyPending: withdrawn key marked
    DestroyPending --> Destroyed: signer confirms destroy
    Destroyed --> [*]
```

**What it shows.** A key is made disabled at revision 1 (`crates/stratum-store/src/app_key.rs:678`). Consent enables it only if its reason set is empty and it is neither destroyed nor pending destruction (`crates/stratum-store/src/app_key.rs:583`). The reasons are `suspension`, `application`, `withdrawal` and `restore`. Adding one disables the key at once and raises the revision, and the key is enabled again only when the set is empty (`crates/stratum-store/src/app_key.rs:35`). A withdrawn installation's key is marked for destruction only while disabled, and recorded destroyed only after the signer has answered (`crates/stratum-store/src/app_key.rs:922`, `crates/stratum-controller/src/keysync.rs:280`).

**Why it is this way.** The store keeps the desired state and the reasons. The signer knows only enabled or disabled at a revision, and its last confirmation is cached beside the desired state (`crates/stratum-store/src/app_key.rs:76`). Keeping the reasons in the store lets suspension, withdrawal and an application disable overlap without one lifting another.

**Invariant:** keys are created and destroyed only under the writer lock, so a reconcile cannot destroy a key a half-finished create is about to name (`crates/stratum-controller/src/keysync.rs:20`).

**Debt:** the store has a public `enable_app_key`, but the controller's only call to it is a fixture helper, while real enabling goes through consent (`crates/stratum-store/src/app_key.rs:731`, `crates/stratum-controller/src/server.rs:865`).

## WK-01.6 Sidecar installations

```mermaid
flowchart TD
    A["installation of a sidecar manifest"] --> B{"schedule given?"}
    B -->|yes| X["refused: a supervised sidecar cannot take a schedule<br/>crates/stratum-controller/src/api/installations.rs:655"]
    B -->|no| C["pending_consent then active"]
    C --> D["member start or stop<br/>crates/stratum-controller/src/api/installations/sidecar.rs:105"]
    D -->|stop| E["current leases revoked, container stopped"]
    D -->|start| F["next worker gets a fresh lease"]
    F --> G["member invokes a named tool<br/>crates/stratum-controller/src/api/installations/sidecar.rs:133"]
    G --> H{"tool in manifest, arguments an object of at most 16 KiB, lease current?"}
    H -->|no| Y["not found, bad request or sidecar offline"]
    H -->|yes| Z["call dispatched to the lease"]
```

**What it shows.** A sidecar installation is the same installation record with a different profile (`crates/stratum-node-core/src/manifest.rs:290`). It takes no schedule (`crates/stratum-controller/src/api/installations.rs:655`). The member's start and stop is recorded against the installation and stopping revokes the current leases (`crates/stratum-controller/src/api/installations/sidecar.rs:93`). An invocation is refused unless the installation is a sidecar that names the tool, the arguments are an object of at most 16 KiB and a current lease is live (`crates/stratum-controller/src/api/installations/sidecar.rs:151`, `crates/stratum-controller/src/api/installations/sidecar.rs:155`, `crates/stratum-controller/src/api/installations/sidecar.rs:163`).

**Why it is this way.** The lease and the grant are shared with jobs, so the sidecar adds no new authority: the same key, the same rules, the same revocation.

**Open:** how the sidecar's container is created and given its lease belongs to the runner and the work launcher, which this topic does not cite (`crates/stratum-controller/src/work/enforce.rs:654`).
