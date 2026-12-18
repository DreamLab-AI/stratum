---
id: WK-05
title: Internal wire contracts
area: work
governing: [docs/crates/stratum-work-wire.md]
adrs: [D05]
sources:
  - crates/stratum-work-wire/src/lib.rs
  - crates/stratum-work-wire/src/lease.rs
  - crates/stratum-work-wire/src/runner.rs
  - crates/stratum-work-wire/src/proxy.rs
  - crates/stratum-work-wire/src/egress.rs
  - crates/stratum-work-wire/src/http.rs
  - crates/stratum-work-wire/src/ids.rs
  - docs/crates/stratum-work-wire.md
verified_commit: 04a35c5071231eadd8b29e8afe3378643726474c
---
## For developers

`stratum-work-wire` holds the bodies, paths and identifiers that three internal Unix sockets speak: `runner.sock`, `proxy.sock` and the egress service's socket (the crate's own first lines name only the first two, `crates/stratum-work-wire/src/lib.rs:1`, `crates/stratum-work-wire/src/lib.rs:15`). It is unpublished, and it links neither the runner's Docker client nor the signer, the store or the gate, so the controller, the pod proxy, the runner and the job library can share one definition of each shape without any of them depending on another (`crates/stratum-work-wire/src/lib.rs:26`). Tenant-visible types stay in `stratum-node-core`.

The crate has three recurring habits. Request bodies refuse unknown members with `deny_unknown_fields` (`crates/stratum-work-wire/src/runner.rs:757`, `crates/stratum-work-wire/src/proxy.rs:243`, `crates/stratum-work-wire/src/egress.rs:122`). An optional or false-by-default member is written only when set, so a body from before a feature is byte-identical afterwards (`crates/stratum-work-wire/src/runner.rs:782`). And the one secret, the lease secret, has a type that cannot print, serialise generally or compare in variable time (`crates/stratum-work-wire/src/lease.rs:71`).

The start gate of issue 129 added a route to the controller's client, `POST /v1/containers/{lease}/release`, and two answer members, `held` and `released`, on `Created`, plus `held` on each `ContainerEntry`. All three are `#[serde(default, skip_serializing_if = "std::ops::Not::not")]`, so a runner without the gate omits them and an older reader sees `false` (`crates/stratum-work-wire/src/runner.rs:843`, `crates/stratum-work-wire/src/runner.rs:849`, `crates/stratum-work-wire/src/runner.rs:911`). Diagram WK-05.3 draws them.

Not covered: the runner server behind `runner.sock` (held, WK-03 and WK-04), the controller's handlers for `proxy.sock`, the proxy's use of its view (WK-06), and the egress service's enforcement (WK-07). This topic is the contract they meet at.

## For the business

When a member's scheduled job runs, several small programs on the node must agree exactly on what to say to each other: the controller that decides, the runner that starts the box, the guard that lets the job reach the member's storage, and the egress service that lets it reach only approved outside addresses. This crate is that agreement written once, so no two programs can drift into slightly different understandings of a lease, a secret or a report.

Two consequences matter to a member. The job's pass is a secret value held in a type that refuses to be written to a log or an error message, and it is never written to a log, and the guard holds only a fingerprint of it, so neither a leaked log nor the guard's own copy gives access. And with the start gate switched on (it is off by default and has not yet been run on a host), a job's container is created but kept waiting until its resource limits have been checked and the signing window is open; this contract carries the facts that let the controller tell a job that never began from one that has.

## WK-05.1 Which socket carries which body

```mermaid
flowchart LR
    CT["controller"]
    subgraph RS["runner.sock, controller calls the runner"]
        R1["containers: create, release, stop, list, remove<br/>crates/stratum-work-wire/src/runner.rs:1214"]
        R2["slots and workspaces: reserve, wipe, ensure<br/>crates/stratum-work-wire/src/runner.rs:1330"]
        R3["egress prepare, daemon info and image facts<br/>crates/stratum-work-wire/src/runner.rs:1295<br/>crates/stratum-work-wire/src/runner.rs:1184"]
    end
    subgraph PS["proxy.sock, the pod proxy calls the controller"]
        P1["lease view poll<br/>crates/stratum-work-wire/src/proxy.rs:25"]
        P2["result report<br/>crates/stratum-work-wire/src/proxy.rs:27"]
        P3["secret release and exchange<br/>crates/stratum-work-wire/src/proxy.rs:33"]
    end
    subgraph ES["egress socket, the egress service calls the controller"]
        E1["poll with held leases and usage<br/>crates/stratum-work-wire/src/egress.rs:32"]
    end
    CT --> RS
    PS --> CT
    ES --> CT
```

**What it shows.** Direction is the point. The controller is the client of `runner.sock` through `RunnerClient`, whose every call connects, sends one request and closes (`crates/stratum-work-wire/src/http.rs:37`, `crates/stratum-work-wire/src/http.rs:143`). On `proxy.sock` and the egress socket the controller is the server: the proxy and the egress service poll it, the proxy at `/internal/v1/leases` and the egress service at `/internal/v1/egress` (`crates/stratum-work-wire/src/proxy.rs:25`, `crates/stratum-work-wire/src/egress.rs:32`). Each socket has a fixed path constant (`crates/stratum-work-wire/src/runner.rs:46`, `crates/stratum-work-wire/src/proxy.rs:23`, `crates/stratum-work-wire/src/egress.rs:26`).

**Why it is this way.** The runner links the Docker client and the controller must not, so the controller reaches Docker only through a small JSON socket (`crates/stratum-work-wire/src/lib.rs:25`). Every client call is one request per connection with `Connection: close`, framed by `Content-Length` alone, and a reply of more than 8 MiB, a repeated length or a missing length is a protocol error (`crates/stratum-work-wire/src/http.rs:44`, `crates/stratum-work-wire/src/http.rs:14`, `crates/stratum-work-wire/src/http.rs:123`, `crates/stratum-work-wire/src/http.rs:134`). The governing record is D05, which keeps job packages away from controller authority.

## WK-05.2 The lease secret type

```mermaid
classDiagram
    class LeaseSecret {
        32 bytes, no Clone, no general serde
        generate from the OS generator, lease.rs:79
        from_hex accepts 64 lower-case hex only, lease.rs:95
        expose_hex is the only reader, lease.rs:106
        sha256 of the 32 bytes, lease.rs:112
        verify_presented compares with ct_eq, lease.rs:126
        Debug and Display print redacted, lease.rs:142
        zeroised on drop, lease.rs:137
    }
    class JobEnv {
        lease_secret via secret_serde, runner.rs:670
        to_env writes STRATUM_LEASE_SECRET, runner.rs:706
    }
    class ViewLease {
        secret_sha256 only, proxy.rs:213
    }
    class CreateRequest {
        carries JobEnv, runner.rs:773
        body zeroised after send, runner.rs:1215
    }
    JobEnv --> LeaseSecret : holds
    CreateRequest --> JobEnv : env
    ViewLease ..> LeaseSecret : hash of
```

**What it shows.** One type serves the controller (which generates it and keeps only its hash), the runner (which receives it once in a create body and writes it into the container's environment) and the proxy (which compares a presented value with the hash it was given). The secret is written as 64 lower-case hex characters, and anything else is refused before hashing (`crates/stratum-work-wire/src/lease.rs:95`, `crates/stratum-work-wire/src/lease.rs:131`). The view carries `secret_sha256`, never the secret (`crates/stratum-work-wire/src/proxy.rs:213`).

**Why it is this way.** The type is the only route by which a secret can be spelled, so the places that could leak it are closed at compile time rather than by review: `Debug` and `Display` print a fixed redaction and the bytes are zeroised on drop (`crates/stratum-work-wire/src/lease.rs:142`, `crates/stratum-work-wire/src/lease.rs:148`, `crates/stratum-work-wire/src/lease.rs:137`). The environment strings built for the container are `Zeroizing` too (`crates/stratum-work-wire/src/runner.rs:706`).

**Invariant:** a presented secret is compared with the stored hash in constant time, after the shape check (`crates/stratum-work-wire/src/lease.rs:123`, `crates/stratum-work-wire/src/lease.rs:126`).

**Invariant:** `LeaseSecret` has no `Serialize` impl and serialises only through `secret_serde`, a `pub(crate)` module used by one field, `JobEnv.lease_secret`, so outside this crate the only ways to spell it are serialising a `JobEnv` or calling `expose_hex` (`crates/stratum-work-wire/src/lease.rs:170`, `crates/stratum-work-wire/src/runner.rs:670`, `crates/stratum-work-wire/src/lease.rs:106`).

## WK-05.3 Runner routes, including the start gate

```mermaid
flowchart TB
    CL["RunnerClient, one call per connection"]
    CL --> C["POST /v1/containers<br/>body CreateRequest<br/>crates/stratum-work-wire/src/runner.rs:1214"]
    CL --> RL["POST /v1/containers/lease/release<br/>no body, empty<br/>crates/stratum-work-wire/src/runner.rs:1230"]
    CL --> ST["POST /v1/containers/lease/stop<br/>no body<br/>crates/stratum-work-wire/src/runner.rs:1240"]
    CL --> OS["POST /v1/owners/pk/stop<br/>no body<br/>crates/stratum-work-wire/src/runner.rs:1250"]
    CL --> LS["GET /v1/containers, optional owner<br/>crates/stratum-work-wire/src/runner.rs:1261"]
    CL --> RM["DELETE /v1/containers/lease<br/>crates/stratum-work-wire/src/runner.rs:1274"]
    CL --> EG["POST /v1/egress/lease<br/>crates/stratum-work-wire/src/runner.rs:1295"]
    C --> CA["Created: name, id, state, limits_verified<br/>held default false, omitted when false<br/>released default false, omitted when false<br/>crates/stratum-work-wire/src/runner.rs:827"]
    RL --> RA["Released: state only<br/>crates/stratum-work-wire/src/runner.rs:855"]
    LS --> LA["ContainerList of ContainerEntry<br/>held default false, omitted when false<br/>crates/stratum-work-wire/src/runner.rs:887"]
```

**What it shows.** The lease routes of `runner.sock`. A create carries the lease secret inside `JobEnv`, a `not_after` bound and an `egress` flag that is omitted when false (`crates/stratum-work-wire/src/runner.rs:758`, `crates/stratum-work-wire/src/runner.rs:782`). The answer says `limits_verified`, and two start-gate facts. `held` means the runner has verified the limits and has not released the container, so the controller releases it once the signing window is open. `released` means the gate had already released it, so the payload may have run, and the controller records the lease as started and does not count a limits failure (`crates/stratum-work-wire/src/runner.rs:843`, `crates/stratum-work-wire/src/runner.rs:849`). The release route sends no body: the client calls `post` with `None` and the answer is `Released { state }` (`crates/stratum-work-wire/src/runner.rs:1230`, `crates/stratum-work-wire/src/runner.rs:855`). A `ContainerEntry` in the list carries `held` so the controller's reconcile can send the release again for a started lease whose container is still held (`crates/stratum-work-wire/src/runner.rs:911`).

**Why it is this way.** A held container exists with its original command not yet run, under profiles `job/3` and `job/4`; `job/2` was already the egress profile, so the gated numbers start at three (`crates/stratum-work-wire/src/runner.rs:75`, `crates/stratum-work-wire/src/runner.rs:78`). The client's contract says the release is idempotent and that the runner reads the limits again first (`crates/stratum-work-wire/src/runner.rs:1220`); the runner, not this crate, enforces it. The client's rustdoc lists the runner's four causes of a `conflict` on release: the container has not been started, it is not running and was never released, the limits no longer match (the runner has then killed the container), and the release marker could not be written (`crates/stratum-work-wire/src/runner.rs:1224`, `crates/stratum-work-wire/src/runner.rs:1225`). `not_gated` is the code for a release asked of a container the gate does not hold (`crates/stratum-work-wire/src/runner.rs:158`). The default-false, skip-if-false form keeps a create or an answer from a runner without the gate identical to the old shape (`crates/stratum-work-wire/src/runner.rs:782`, `crates/stratum-work-wire/src/runner.rs:843`).

**Invariant:** `held` and `released` default to false when absent and are not written when false, on `Created`, and `held` alone on `ContainerEntry`, so an older peer's body parses and a newer reader treats its silence as "not held" (`crates/stratum-work-wire/src/runner.rs:843`, `crates/stratum-work-wire/src/runner.rs:849`, `crates/stratum-work-wire/src/runner.rs:911`).

**Drift:** the governing document's account of the `runner` module, including its start-gate section, does not list the slot routes (`reserve`, `wipe`) or the workspace ensure route as part of `RunnerClient`, and it mentions the ensure route only as scripted-runner test behaviour; nor does it name the `job/2` egress profile, though it names `job/1`, `job/3` and `job/4` (`docs/crates/stratum-work-wire.md:17`, `docs/crates/stratum-work-wire.md:19`, `docs/crates/stratum-work-wire.md:46`, `crates/stratum-work-wire/src/runner.rs:1330`, `crates/stratum-work-wire/src/runner.rs:1367`, `crates/stratum-work-wire/src/runner.rs:1385`, `crates/stratum-work-wire/src/runner.rs:69`).

## WK-05.4 The proxy view

```mermaid
flowchart TB
    PX["pod proxy, one poll at a time"]
    PX -->|"GET with query"| Q["LeaseViewQuery<br/>proxy boot id, epoch and after together or neither<br/>wait clamped to 30, pod_auth_refused<br/>crates/stratum-work-wire/src/proxy.rs:132"]
    Q --> V["LeaseView<br/>epoch, rev, lease_secs, canonical_origin, leases<br/>crates/stratum-work-wire/src/proxy.rs:253"]
    V --> VL["ViewLease<br/>state, secret_sha256, installation, app key, owner<br/>deadline, max_body_bytes, containers, secrets<br/>crates/stratum-work-wire/src/proxy.rs:206"]
    VL --> ST["state: claimed, started, ended<br/>crates/stratum-work-wire/src/proxy.rs:192"]
    PX -->|"POST result"| RR["ResultReport, members alphabetical, nulls written<br/>crates/stratum-work-wire/src/proxy.rs:333"]
    RR --> K["canonical_body_sha256, the idempotency key<br/>crates/stratum-work-wire/src/proxy.rs:412"]
    RR --> AK["ResultAck: job and state<br/>crates/stratum-work-wire/src/proxy.rs:377"]
    PX -->|"POST secret name"| SR["SecretReleaseRequest: lease and name<br/>crates/stratum-work-wire/src/proxy.rs:244"]
    PX -->|"POST exchange"| EX["WorkerExchange: lease and Exchange<br/>crates/stratum-work-wire/src/proxy.rs:460"]
```

**What it shows.** The query is parsed strictly: an unknown or repeated parameter, a parameter with no value, or `epoch` without `after` (or the reverse) is a `QueryError`, which the controller answers 400 (`crates/stratum-work-wire/src/proxy.rs:132`, `crates/stratum-work-wire/src/proxy.rs:146`, `crates/stratum-work-wire/src/proxy.rs:148`, `crates/stratum-work-wire/src/proxy.rs:159`). `wait` is clamped to 30 seconds (`crates/stratum-work-wire/src/proxy.rs:168`). A lease in the view is `claimed`, `started` or `ended`; an ended one stays for 300 seconds and serves only the result route (`crates/stratum-work-wire/src/proxy.rs:192`, `crates/stratum-work-wire/src/proxy.rs:52`). A job's own body, `JobResult`, has no lease, and the proxy fills it in from the socket the body arrived on with `for_lease` (`crates/stratum-work-wire/src/proxy.rs:350`, `crates/stratum-work-wire/src/proxy.rs:363`). The secret-release body is accepted only with `lease` and `name`, and `secrets` on a `ViewLease` names the only secrets the proxy may ask for (`crates/stratum-work-wire/src/proxy.rs:244`, `crates/stratum-work-wire/src/proxy.rs:235`). The exchange frame is capped at 32 KiB and only the proxy supplies the lease identifier (`crates/stratum-work-wire/src/proxy.rs:422`, `crates/stratum-work-wire/src/proxy.rs:460`).

**Why it is this way.** A result can be sent twice, by a job that did not see the answer or by the proxy retrying. The key is the hash of the parsed report written compactly with its members in alphabetical order, so whitespace and member order in the job's bytes do not change it, and the controller and the proxy compute it from the same code (`crates/stratum-work-wire/src/proxy.rs:412`, `crates/stratum-work-wire/src/proxy.rs:413`). The view's `LEASE_SECS` of 300 is how long an answer is good for (`crates/stratum-work-wire/src/proxy.rs:44`).

**Invariant:** the lease in a `ResultReport` is never supplied by the job: `JobResult` has no `lease` member and refuses unknown ones, so a job cannot name another lease (`crates/stratum-work-wire/src/proxy.rs:349`, `crates/stratum-work-wire/src/proxy.rs:363`).

**Drift:** the governing document's account of the `proxy` module does not mention `LEASE_EXCHANGE_PATH`, `EXCHANGE_PATH`, `Invocation`, `ToolReply`, `Exchange` or `WorkerExchange`, which the module defines (`docs/crates/stratum-work-wire.md:18`, `crates/stratum-work-wire/src/proxy.rs:418`, `crates/stratum-work-wire/src/proxy.rs:460`).

## WK-05.5 Identifier forms

```mermaid
flowchart TB
    M["hex16_id macro<br/>crates/stratum-work-wire/src/ids.rs:62"]
    M --> L["LeaseId<br/>crates/stratum-work-wire/src/lease.rs:14"]
    M --> B["BootId<br/>crates/stratum-work-wire/src/ids.rs:125"]
    M --> E["Epoch<br/>crates/stratum-work-wire/src/ids.rs:142"]
    D["decode_hex16: 32 lower-case hex digits, else error<br/>crates/stratum-work-wire/src/ids.rs:50"]
    M --> D
    HP["hex_pk: owner and app keys as 64 hex, never did:nostr text<br/>crates/stratum-work-wire/src/ids.rs:185"]
    SS["LeaseSecret: 64 hex, a separate type<br/>crates/stratum-work-wire/src/lease.rs:131"]
    CN["container_name: stratum, first 16 hex of node key, lease<br/>crates/stratum-work-wire/src/runner.rs:258"]
    L --> CN
    MN["MonoNanos: CLOCK_MONOTONIC as a JSON integer<br/>crates/stratum-work-wire/src/lease.rs:212"]
    NA["not_after: now plus 30 s<br/>crates/stratum-work-wire/src/lease.rs:254"]
    MN --> NA
```

**What it shows.** A lease, a boot identifier and an epoch are one macro's output: 16 bytes, written and parsed as exactly 32 lower-case hex digits, with string serde (`crates/stratum-work-wire/src/ids.rs:62`, `crates/stratum-work-wire/src/ids.rs:50`, `crates/stratum-work-wire/src/ids.rs:110`, `crates/stratum-work-wire/src/ids.rs:115`). Upper case is refused. Owner and application keys travel as 64 lower-case hex and never as `did:nostr:` text (`crates/stratum-work-wire/src/ids.rs:185`). A container's name is `stratum-<first 16 hex of the node key>-<lease>` (`crates/stratum-work-wire/src/runner.rs:258`). A `not_after` is the controller's monotonic reading plus 30 seconds, and the runner does not begin a create whose bound has passed (`crates/stratum-work-wire/src/lease.rs:189`, `crates/stratum-work-wire/src/lease.rs:254`).

**Why it is this way.** One canonical spelling means one comparison: a value is either in the form or it is a parse error, so no two spellings of an identifier can be two different leases. The boot identifier lets every peer see a restart, and an epoch gives revisions a scope that a controller restart resets (`crates/stratum-work-wire/src/ids.rs:125`, `crates/stratum-work-wire/src/ids.rs:142`). Readings of `CLOCK_MONOTONIC` are comparable between controller and runner only because the two daemons share a time namespace, which the type's own comment records as a host finding rather than a guarantee of the type (`crates/stratum-work-wire/src/lease.rs:193`).

## WK-05.6 The egress messages

```mermaid
sequenceDiagram
    autonumber
    participant S as egress service
    participant C as controller
    S->>C: POST egress poll, EgressPoll boot id, held leases, usage rows
    Note over S,C: held at most 4096 leases, usage at most 512 rows, body at most 1 MiB
    C-->>S: EgressView fresh_secs, lan_cidrs, leases
    Note over C,S: each EgressLeaseView has expires_in_secs, destinations, lan_destinations, max_bytes, carried
    S->>S: serve each listed lease, close every other
    S->>C: next poll one second later, cumulative usage
    Note over S,C: no lease secret in the view, no other lease's data
```

**What it shows.** The egress service polls once a second with its boot identifier, the leases whose socket it holds, and cumulative usage rows, one per destination or refusal reason (`crates/stratum-work-wire/src/egress.rs:46`, `crates/stratum-work-wire/src/egress.rs:123`, `crates/stratum-work-wire/src/egress.rs:86`). The controller answers with a view the service may rely on for 300 seconds and, per lease, the exact destinations, a byte cap, the bytes already counted (so the cap holds across a service restart) and the seconds to the deadline (`crates/stratum-work-wire/src/egress.rs:50`, `crates/stratum-work-wire/src/egress.rs:138`, `crates/stratum-work-wire/src/egress.rs:178`). Bounds are fixed in the contract: 4 tunnels per lease, 30 connects a minute per lease, 32 tunnels a node, 512 usage rows, 4096 held leases, 1 MiB per poll (`crates/stratum-work-wire/src/egress.rs:57`, `crates/stratum-work-wire/src/egress.rs:60`, `crates/stratum-work-wire/src/egress.rs:66`, `crates/stratum-work-wire/src/egress.rs:69`, `crates/stratum-work-wire/src/egress.rs:72`, `crates/stratum-work-wire/src/egress.rs:75`).

**Why it is this way.** The service gets expiry as seconds from now rather than a timestamp, so no clock is shared, and it gets no lease secret and no other lease's data, so a compromised service cannot present as a job (`crates/stratum-work-wire/src/egress.rs:143`, `crates/stratum-work-wire/src/egress.rs:135`). The controller counts the service as holding a lease for 10 seconds after its last poll, which is how it learns a socket exists (`crates/stratum-work-wire/src/egress.rs:54`). The anti-SSRF decisions that use this view are WK-07.

**Invariant:** the view is `deny_unknown_fields` on the poll, the lease view and the answer, so a field added on one side without the other is a parse failure and not silently ignored (`crates/stratum-work-wire/src/egress.rs:122`, `crates/stratum-work-wire/src/egress.rs:137`, `crates/stratum-work-wire/src/egress.rs:177`).

**Drift:** the governing document's public-surface list has no entry for the `egress` module, and describes the crate as covering two internal sockets, though the module and its constants and messages are public (`docs/crates/stratum-work-wire.md:3`, `docs/crates/stratum-work-wire.md:23`, `crates/stratum-work-wire/src/egress.rs:123`).
