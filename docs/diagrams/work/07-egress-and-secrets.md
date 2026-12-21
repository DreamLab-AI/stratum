---
id: WK-07
title: Egress and secrets for applications
area: work
governing: [docs/design/ADR.md, docs/expectations/step-4f.md]
adrs: [D05, D09, D12]
sources:
  - crates/stratum-egress/src/lib.rs
  - crates/stratum-egress/src/policy.rs
  - crates/stratum-egress/src/proxy.rs
  - crates/stratum-egress/src/stop.rs
  - crates/stratum-egress/src/jobs/mod.rs
  - crates/stratum-egress/src/jobs/own.rs
  - crates/stratum-egress/src/jobs/registry.rs
  - crates/stratum-egress/src/jobs/sockets.rs
  - crates/stratum-egress/src/jobs/tunnel.rs
  - crates/stratum-egress/src/jobs/poller.rs
  - crates/stratum-egress/src/jobs/hello.rs
  - crates/stratum-egress/src/bin/stratum_egress_proxy.rs
  - crates/stratum-egress/src/bin/stratum_egress_jobs.rs
  - crates/stratum-node-core/src/app_egress.rs
  - crates/stratum-node-core/src/app_secrets.rs
  - crates/stratum-controller/src/egress.rs
  - crates/stratum-controller/src/api/egress.rs
  - crates/stratum-controller/src/api/proxy.rs
  - crates/stratum-controller/src/api/catalogue.rs
  - crates/stratum-controller/src/api/installations/egress.rs
  - crates/stratum-controller/src/api/installations/secrets.rs
  - crates/stratum-pod-proxy/src/handler.rs
  - crates/stratum-node-sdk/src/client.rs
  - crates/stratum-store/src/egress.rs
  - docs/design/ADR.md
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

A job container has no network, so anything it needs from outside the node goes through one of two narrow doors. Both are policed by processes other than the job and neither holds the member's secrets. The first is egress: a per-lease Unix socket on the egress service, which accepts HTTP `CONNECT` for the exact destinations the controller lists for that lease and nowhere else (`crates/stratum-egress/src/jobs/mod.rs:1`). The second is a secret: a value the member encrypted for the signer, which the job may fetch once per lease and name through the pod proxy (`crates/stratum-pod-proxy/src/handler.rs:352`).

What a lease may reach is the intersection of four things: the manifest's list, the administrator's approval of the class, the node's switch and the destinations the member consented to (`crates/stratum-node-core/src/app_egress.rs:3`). The controller computes it in one function and the egress service enforces it, polling once a second (`crates/stratum-controller/src/egress.rs:294`, `crates/stratum-controller/src/egress.rs:35`). The egress service holds no key, no lease secret, no secret value and no policy of its own (`crates/stratum-egress/src/jobs/mod.rs:5`). A separate, older proxy in the same crate serves workspace containers from a domain allowlist (`crates/stratum-egress/src/proxy.rs:188`).

Not covered: the lease and view wire types (WK-05, held), the signer's storage of a secret, the runner's creation of the container and its mounts (WK-03 and WK-04, held), and the sidecar relay binary in the same crate (FD-01).

## For the business

An application can be allowed to talk to specific outside services, such as one named web address, but only when four people or settings all agree: the application's author asked for it, the operator approved it for that application, the node's own switch is on, and the member who installed it agreed to the exact list. If any one says no, the application reaches nothing. Widening later does not quietly widen an existing installation. The member must agree again.

Passwords and tokens that an application needs are handled differently from other data. The member locks the value on their own machine so that only the node's signing service can open it. The node's main program never sees the value. When a job asks for it, the node records the release first and then hands it over once for that run, never again for the same run.

## WK-07.1 Egress paths

```mermaid
flowchart TB
    subgraph WS["workspace container"]
        W1["agent or tool"]
    end
    subgraph JB["job container, no network"]
        J1["job code"]
    end
    W1 -->|"CONNECT over a Unix socket"| WP["workspace proxy<br/>crates/stratum-egress/src/proxy.rs:188"]
    J1 -->|"CONNECT, per-lease socket, no lease secret"| JS["job egress service<br/>crates/stratum-egress/src/jobs/tunnel.rs:241"]
    WP --> AL["domain allowlist, or any public host if the operator opts in<br/>wildcards allowed, port list<br/>crates/stratum-egress/src/policy.rs:136"]
    AL --> DNS1["resolve, keep public addresses"]
    JS --> V["lease view from the controller<br/>exact host and port per lease<br/>crates/stratum-egress/src/jobs/poller.rs:141"]
    V --> DNS2["resolve once, classify every address"]
    DNS1 --> NET["outside network"]
    DNS2 --> NET
    CT["controller<br/>crates/stratum-controller/src/egress.rs:294"] -->|"answer to a poll"| V
```

**What it shows.** Two services in one crate. The workspace proxy matches host and port against a list of exact names and `*.suffix` patterns and resolves only after a match (`crates/stratum-egress/src/policy.rs:136`, `crates/stratum-egress/src/proxy.rs:214`, `crates/stratum-egress/src/proxy.rs:227`). The job service matches host and port exactly against the lease's own list, with no wildcard and no IP literal for an external destination (`crates/stratum-egress/src/jobs/mod.rs:21`).

The workspace proxy has a second mode. Started with `--allow-any-public-host`, every host name passes the name check, while IP literals are still refused, the port list still applies and only public addresses are dialled after resolution (`crates/stratum-egress/src/policy.rs:109`, `crates/stratum-egress/src/policy.rs:141`, `crates/stratum-egress/src/bin/stratum_egress_proxy.rs:73`). The amendment of 19 December to D09 allows it for a single-operator node only (`docs/design/ADR.md:17`); the job service has no such mode.

**Why it is this way.** A workspace needs a broad, stable list of registries and model providers. A job needs the few destinations one installation's member agreed to, which vary per lease and change while it runs. So the job service takes its list from the controller on each poll and closes a tunnel when its lease leaves the view or narrows past that destination (`crates/stratum-egress/src/jobs/mod.rs:50`).

**Invariant:** the job egress socket takes no lease secret. The service is the one process with a route to the outside, so it is given nothing to leak (`crates/stratum-node-sdk/src/client.rs:217`).

## WK-07.2 CONNECT decision

```mermaid
sequenceDiagram
    autonumber
    participant J as job
    participant S as egress service
    participant R as resolver
    participant D as destination
    J->>S: CONNECT host:port
    S->>S: method CONNECT, target host:port, else 405 or 400
    S->>S: lease in view, view fresh, lease before deadline
    S->>S: charge the lease rate limit, refused attempts too
    S->>S: host and port equal an entry exactly, else 403 not_listed
    S->>S: byte cap, tunnel limit for the lease, tunnel limit for the node
    S->>R: resolve once, only now
    R-->>S: every address
    S->>S: classify every address by the class it was listed in
    S->>D: connect to a classified address
    S-->>J: 200 Connection Established
    J->>S: first bytes, a TLS ClientHello
    S->>S: server name must equal the destination host
    S->>D: forward the bytes unchanged
    S->>S: count bytes both ways against the cap
```

**What it shows.** The order is the contract: method, lease and view, rate, allowlist, caps, then resolution, then classification, then the connection (`crates/stratum-egress/src/jobs/mod.rs:15` to `crates/stratum-egress/src/jobs/mod.rs:50`). The defaults are 16 connections per lease socket, a 10 second handshake and a 15 second connect (`crates/stratum-egress/src/jobs/sockets.rs:44`, `crates/stratum-egress/src/jobs/registry.rs:67`, `crates/stratum-egress/src/jobs/registry.rs:68`). The refusals carry fixed reasons such as `not_listed`, `stale_view`, `byte_cap`, `address_class` and `server_name`, with 429 for the rate and tunnel limits (`crates/stratum-egress/src/jobs/registry.rs:84` to `crates/stratum-egress/src/jobs/registry.rs:106`).

**Why it is this way.** The name is not resolved until it is known to be listed, so a job cannot use a DNS lookup as a channel out. The connection goes to an address that was classified, never to the name, so the answer judged is the answer used (`crates/stratum-egress/src/jobs/tunnel.rs:262`, `crates/stratum-egress/src/jobs/tunnel.rs:298`). For an external destination, nothing is forwarded until the first bytes are a `ClientHello` that names the destination, and the 200 is sent before that wait (`crates/stratum-egress/src/jobs/tunnel.rs:338`).

**Debt:** the server-name check does not see inside the encrypted stream. A request whose `Host` header differs from the server name, on a front end that routes by it, is not caught, and a hello with Encrypted Client Hello shows only its outer name. The statement the member consents to says so (`crates/stratum-egress/src/jobs/hello.rs:11`).

## WK-07.3 Anti-SSRF filtering

```mermaid
flowchart TD
    A["every address a name resolved to"] --> C{"class the destination was listed in"}
    C -->|external| E1{"public address?<br/>crates/stratum-egress/src/policy.rs:189"}
    E1 -->|no| X1["refuse the whole answer: address_class"]
    E1 -->|yes| E2{"one of the host's own addresses?"}
    E2 -->|yes| X2["refuse: host_address"]
    E2 -->|no| OK["connect to a classified address"]
    C -->|LAN| L1{"IP literal?"}
    L1 -->|yes| L2["judged as written, not resolved"]
    L1 -->|no| L3["resolved, every address judged"]
    L2 --> L4{"inside the node's LAN ranges, and clear of the service's own table,<br/>its own networks and the range's network and broadcast address?"}
    L3 --> L4
    L4 -->|no| X3["refuse: lan_host_address or address_class"]
    L4 -->|yes| OK
```

**What it shows.** An external address must be public: loopback, private, link-local including the metadata range, multicast, unspecified, carrier-grade NAT and documentation ranges are all refused, and for IPv6 anything outside global unicast or inside the transitional ranges (`crates/stratum-egress/src/policy.rs:196`, `crates/stratum-egress/src/policy.rs:214`). A range that embeds an IPv4 address is refused rather than judged by the embedded address (`crates/stratum-egress/src/policy.rs:185`). One bad address refuses the whole answer, not only that address (`crates/stratum-egress/src/jobs/tunnel.rs:298`). A LAN destination is judged against the node's operator-written ranges and the service's own table of addresses no class may reach, which does not come from the view, so a controller that lists the metadata address still cannot reach it (`crates/stratum-egress/src/jobs/mod.rs:27`, `crates/stratum-egress/src/jobs/tunnel.rs:129`).

**Why it is this way.** A name the member controls can point at the host's own public address, so an external address is also checked against the host's addresses (`crates/stratum-egress/src/jobs/tunnel.rs:132`). Without a reading of its own networks the service cannot tell the host's gateway from a device, so the LAN class reaches nothing (`crates/stratum-egress/src/jobs/tunnel.rs:142`, `crates/stratum-egress/src/jobs/own.rs:13`).

**Invariant:** no flag, environment variable or Cargo feature turns the classification off. The tests use fakes of the resolver and connector instead (`crates/stratum-egress/src/jobs/mod.rs:63`).

## WK-07.4 Per-job tunnel

```mermaid
sequenceDiagram
    autonumber
    participant S as egress service
    participant C as controller
    participant T as store rows
    loop once a second
        S->>C: poll with boot id, leases whose socket it holds, cumulative usage
        C->>C: replaced boot refused with 409
        C->>T: record usage growth, leases that consented to egress only
        C->>T: read approval, consent, manifest for each current lease
        C->>C: build the view, the intersection of four
        C-->>S: leases to serve, destinations, seconds left, byte cap
        C->>C: record which leases the service holds
    end
    S->>S: bind a socket for each new lease, close a tunnel whose lease left
```

**What it shows.** One poll does both jobs: the service reports and the controller answers with the whole view (`crates/stratum-controller/src/api/egress.rs:88`). The usage goes to the store first, so the answer's caps count it (`crates/stratum-controller/src/api/egress.rs:111`). The service is not trusted with the content of what it reports: the store takes only growth, only for a lease of an installation that consented to egress, and bounds the rows per lease (`crates/stratum-controller/src/api/egress.rs:13`). The byte cap is the smaller of the manifest's ceiling and the node's per-lease limit, and what the owner's day leaves (`crates/stratum-controller/src/egress.rs:273`). A lease whose application declares that it acts outside the node is listed only if the offer and the consent both cover that (`crates/stratum-controller/src/egress.rs:294`).

**Why it is this way.** A launch waits until the service holds the lease's socket, so a job never starts with a mount whose socket does not exist (`crates/stratum-controller/src/egress.rs:32`, `crates/stratum-controller/src/egress.rs:195`). The newest service boot wins and a replaced one is refused, with the last 65,536 remembered (`crates/stratum-controller/src/egress.rs:60`, `crates/stratum-controller/src/egress.rs:136`). The service refuses every tunnel after 300 seconds without an answer (`crates/stratum-controller/src/egress.rs:38`).

**Invariant:** the egress route is served alone on its own socket, in a directory the egress service mounts and the pod proxy does not, so the service can reach no secret route and the proxy can reach no egress one (`crates/stratum-controller/src/api/egress.rs:4`).

**Invariant:** the member consents to a hash the client recomputes from the destinations it prints. The node recomputes it again and refuses with `terms_changed` if they differ, and stores the set it computed, never the request's (`crates/stratum-node-core/src/app_egress.rs:21`). A widening after consent adds nothing until the member consents again (`crates/stratum-controller/src/api/installations/egress.rs:11`).

## WK-07.5 Secret submission and release

```mermaid
sequenceDiagram
    autonumber
    actor M as member client
    participant C as controller
    participant G as signer
    participant P as pod proxy
    participant J as job
    M->>C: GET secrets, names and states, recipient with the node signature
    M->>M: check the recipient signature, encrypt with age to that recipient
    M->>C: POST secret, signed request with the age file
    C->>C: verify member, installation, name declared in the manifest
    C->>G: exact Authorization and body
    G-->>C: stored, with event id
    C->>C: record the row as set
    J->>P: GET lease secrets name, Bearer lease secret
    P->>C: release request, lease and name
    C->>C: lease started and allowed, name declared, write secret.released
    C-->>P: 200, no value
    P->>G: release secret for key, lease and name
    G-->>P: value
    P-->>J: 200 octet-stream, Cache-Control no-store
```

**What it shows.** The value is an `age` file made on the member's machine to a post-quantum recipient that only the signer holds, inside a request the member signed (`crates/stratum-node-core/src/app_secrets.rs:1`). The controller never holds a key that can decrypt it (`crates/stratum-controller/src/api/installations/secrets.rs:12`). The signer is asked first and the store written second, so a row says `set` only for a value the signer answered for. A crash between the two leaves a value the store does not know, which the reconcile adopts (`crates/stratum-controller/src/api/installations/secrets.rs:197`, `crates/stratum-controller/src/api/installations/secrets.rs:206`). The recipient the client is shown comes with the node's signature, and the client's check is in the shared crate (`crates/stratum-controller/src/api/installations/secrets.rs:110`, `crates/stratum-node-core/src/app_secrets.rs:320`).

**Why it is this way.** The release is recorded before the signer is asked, so the log can say a secret was released that the signer then refused, and never the reverse (`crates/stratum-controller/src/api/proxy.rs:204`, `crates/stratum-controller/src/api/proxy.rs:230`). Once per lease and name is kept in the store, so it holds across a signer restart. Any failure after the controller's yes is `secret_unavailable`, which the job's library does not retry, because the lease would then be told it has the secret (`crates/stratum-pod-proxy/src/handler.rs:402`, `crates/stratum-node-sdk/src/client.rs:329`).

**Invariant:** the secret name is `[a-z][a-z0-9_]{0,31}`, a manifest declares at most 8, and a value is 1 to 4096 bytes (`crates/stratum-node-core/src/app_secrets.rs:66`, `crates/stratum-node-core/src/app_secrets.rs:24`, `crates/stratum-node-core/src/app_secrets.rs:35`).

**Debt:** the proxy decides whether a 409 from the controller means `secret_released` by searching the answer for the bytes `"code":"secret_released"`, rather than parsing it (`crates/stratum-pod-proxy/src/handler.rs:423`, `crates/stratum-pod-proxy/src/handler.rs:466`).

**Open:** a compromised controller could re-key an installation, or invent one, and set a value of its own, because the signer takes a key's owner and origin from the controller. An attestation of the job-to-key binding by something other than the controller is recorded as open work (`crates/stratum-controller/src/api/installations/secrets.rs:15`, `crates/stratum-controller/src/api/installations/secrets.rs:20`).

## WK-07.6 Rotation and deletion

```mermaid
stateDiagram-v2
    [*] --> Unset: declared in the manifest
    Unset --> Set: member sets a value
    Set --> Set: member sets a newer signed value
    Set --> Unset: member deletes it
    Set --> Missing: restore from a backup, or a lost volume
    Missing --> Set: member sets it again
    Missing --> Unset: member deletes it
```

**What it shows.** The member sees three states for each declared secret: `set` when the signer holds a value, `missing` when a value was set and the signer no longer holds it, and `unset` when none is held (`crates/stratum-node-core/src/app_secrets.rs:111`). A backup carries no secret values, so a restore turns `set` into `missing` and the member sets it again (`crates/stratum-node-core/src/app_secrets.rs:114`). A set replaces the value. The signer refuses an older signed request as stale, so a delayed request cannot overwrite a newer value (`crates/stratum-controller/src/api/installations/secrets.rs:85`). A delete asks the signer first, and skips it when the installation's key does not exist yet, since the signer then holds nothing (`crates/stratum-controller/src/api/installations/secrets.rs:254`, `crates/stratum-controller/src/api/installations/secrets.rs:256`).

**Why it is this way.** Both routes check what the store would refuse before the signer is changed, so a refused request does not leave the signer and the store disagreeing (`crates/stratum-controller/src/api/installations/secrets.rs:137`). The view never carries a value or part of a ciphertext (`crates/stratum-node-core/src/app_secrets.rs:148`).

**Invariant:** the egress byte counters are cumulative and the store takes only growth; it keeps at most 16 usage destinations per lease (`crates/stratum-store/src/egress.rs:34`), enforced in `record_egress_usage` (`crates/stratum-store/src/egress.rs:399`), and the controller refuses an oversized poll first (`crates/stratum-controller/src/api/egress.rs:95`).
