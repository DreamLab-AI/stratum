---
id: WK-06
title: The pod proxy and the job SDK
area: work
governing: [docs/crates/stratum-pod-proxy.md, docs/crates/stratum-node-sdk.md]
adrs: [D04, D05]
sources:
  - crates/stratum-pod-proxy/src/lib.rs
  - crates/stratum-pod-proxy/src/main.rs
  - crates/stratum-pod-proxy/src/handler.rs
  - crates/stratum-pod-proxy/src/limits.rs
  - crates/stratum-pod-proxy/src/poller.rs
  - crates/stratum-pod-proxy/src/respond.rs
  - crates/stratum-pod-proxy/src/sockets.rs
  - crates/stratum-pod-proxy/src/view.rs
  - crates/stratum-node-sdk/src/lib.rs
  - crates/stratum-node-sdk/src/client.rs
  - crates/stratum-node-sdk/src/env.rs
  - crates/stratum-node-sdk/src/http.rs
  - crates/stratum-node-sdk/src/egress.rs
  - crates/stratum-node-sdk/src/clock.rs
  - crates/stratum-gate/src/handler.rs
  - crates/stratum-node-core/src/error_code.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

A job container has no network. Its single way to the member's pod is a Unix socket the pod proxy binds for that one lease, and the job library, `stratum-node-sdk`, is the code on the job side of that socket (`crates/stratum-pod-proxy/src/lib.rs:1`, `crates/stratum-node-sdk/src/lib.rs:1`). The proxy treats every container as hostile: it parses with the gate's strict HTTP grammar, checks a per-lease secret, confines the path to the lease's grant, asks the signer for a NIP-98 header as the installation's key, and sends one request on to the gate. It holds no key and no secret of its own (`crates/stratum-pod-proxy/src/lib.rs:12`, `crates/stratum-pod-proxy/src/lib.rs:31`).

The proxy learns which leases exist by long-polling the controller, and a view that stops being renewed stops all job requests within 300 seconds. The SDK is blocking, runs no async runtime and links neither the signer nor the store, so a job library cannot reach custody code (`crates/stratum-node-sdk/src/lib.rs:33`).

Not covered: the controller's side of the lease view and the lease secret's type (WK-05, held), the signer, how a secret's value is released (WK-07 shows the job's call only), and the gate's treatment of the request after it leaves the proxy (GT-01).

## For the business

A scheduled job runs shut in a box with no internet. To save its output into the member's storage it must go through a small guard on the node. The guard checks that the job still holds a current pass, that the folder it asks about is one the member agreed to, and that it is not asking too often. Only then does the guard sign the request, as the application and not as the member, and send it on.

If the node's own bookkeeping stops answering the guard, the guard stops letting jobs through after five minutes. That is deliberate: a guard that cannot confirm a pass is still valid refuses, and the job's library waits and tries again later.

## WK-06.1 Proxy per lease

```mermaid
flowchart LR
    subgraph JOB["job container, no network"]
        J["job code with the SDK"]
    end
    subgraph PX["pod proxy process"]
        S["socket per lease<br/>crates/stratum-pod-proxy/src/sockets.rs:43"]
        H["request handler<br/>crates/stratum-pod-proxy/src/handler.rs:122"]
        V["held lease view<br/>crates/stratum-pod-proxy/src/view.rs:102"]
        PL["poller<br/>crates/stratum-pod-proxy/src/poller.rs:165"]
    end
    CT["controller proxy socket"]
    SG["signer application socket"]
    GT["gate proxy listener"]
    J -->|"pod.sock, Bearer lease secret"| S
    S --> H
    H --> V
    PL -->|"long poll for the lease view"| CT
    PL --> V
    H -->|"sign request"| SG
    H -->|"signed request"| GT
    H -->|"result, unsigned"| CT
```

**What it shows.** The proxy binds one socket per lease in its view. The lease directory is made with mode 0750 and the socket set to 0660 with `chmod` after `bind`, so the process umask never decides who may connect (`crates/stratum-pod-proxy/src/sockets.rs:31`, `crates/stratum-pod-proxy/src/sockets.rs:34`, `crates/stratum-pod-proxy/src/sockets.rs:56`, `crates/stratum-pod-proxy/src/sockets.rs:60`). A request on a socket is checked only against that socket's lease (`crates/stratum-pod-proxy/src/handler.rs:104`). Each socket allows 16 connections at once, and a seventeenth is closed unread (`crates/stratum-pod-proxy/src/limits.rs:77`).

**Why it is this way.** The lease is the unit of authority. A job that obtains another lease's secret still cannot use it on its own socket, because the secret is compared only with the hash for the socket it arrived on (`crates/stratum-pod-proxy/src/handler.rs:114`).

**Invariant:** the proxy binds the socket of every newly listed lease before it sends the poll that reports the revision listing it, which is how the controller learns the proxy holds the lease (`crates/stratum-pod-proxy/src/lib.rs:48`, `crates/stratum-pod-proxy/src/poller.rs:114`).

## WK-06.2 Request handling

```mermaid
sequenceDiagram
    autonumber
    participant J as job
    participant P as proxy handler
    participant L as limiter
    participant G as signer
    participant W as gate
    J->>P: PUT pod path with Bearer secret
    P->>P: parse head with the strict grammar
    P->>P: find lease in the view, else lease_expired or lease_revoked
    P->>P: compare secret hash in constant time
    P->>P: refuse any query string
    P->>P: dispatch on the exact path prefix
    P->>P: state must be started and before deadline
    P->>P: governing grant, method allowed, body not over max
    P->>L: reserve in-flight and body budget
    P->>L: take tokens for the application key
    J->>P: whole body (10 s stall, 60 s in all)
    P->>P: look up the lease again, same secret hash, state again
    P->>G: sign method, URL and payload hash
    G-->>P: Authorization header
    P->>W: one request built from parsed parts
    W-->>P: answer
    P-->>J: only Content-Type, Content-Length, ETag, Retry-After and the body
```

**What it shows.** The order is fixed: the view and the secret first (`crates/stratum-pod-proxy/src/handler.rs:104`, `crates/stratum-pod-proxy/src/handler.rs:141`), then any query is refused, whatever the route (`crates/stratum-pod-proxy/src/handler.rs:148`), then the route by exact path (`crates/stratum-pod-proxy/src/handler.rs:154` to `crates/stratum-pod-proxy/src/handler.rs:166`). A pod request needs a `started` lease before its deadline (`crates/stratum-pod-proxy/src/handler.rs:174`), then the longest granted container that holds the path (`crates/stratum-pod-proxy/src/handler.rs:268`), an operation that grant allows, a declared length within the lease's limit, a reservation and a token (`crates/stratum-pod-proxy/src/handler.rs:294` to `crates/stratum-pod-proxy/src/handler.rs:308`). The lease is checked again after the body is in (`crates/stratum-pod-proxy/src/handler.rs:315`), and only then is the signer asked (`crates/stratum-pod-proxy/src/handler.rs:322`). The request sent on is built from parsed parts only: method, path, `Content-Type`, `If-Match`, `If-None-Match`, the canonical authority as `Host`, the signer's header and a generated length (`crates/stratum-pod-proxy/src/handler.rs:578`).

**Why it is this way.** The job controls bytes and nothing else. It cannot name a header, a host or another member's path: the grant function returns nothing for a path in another pod, an ACL or no granted container (`crates/stratum-pod-proxy/src/handler.rs:268`). The second lease check exists because the body can take up to 60 seconds, long enough for a revocation to arrive.

**Invariant:** a payload hash is sent to the signer exactly when the method is `PUT` (`crates/stratum-pod-proxy/src/handler.rs:527`).

**Invariant:** a 401 from the pod server that carries the pod's own challenge is rewritten to a retryable `pod_auth_refused` and counted, and any other 401 from the gate is logged as an error and relayed unchanged (`crates/stratum-pod-proxy/src/handler.rs:329`, `crates/stratum-pod-proxy/src/handler.rs:516`).

**Drift:** the crate's own account of the dispatch says a request is a result report, one of four pod methods, or 404 (`crates/stratum-pod-proxy/src/lib.rs:19`, `crates/stratum-pod-proxy/src/lib.rs:29`). The handler also serves a reverse-call route and a secret route before the pod route (`crates/stratum-pod-proxy/src/handler.rs:154`, `crates/stratum-pod-proxy/src/handler.rs:163`).

## WK-06.3 Limits and refusals

```mermaid
flowchart TD
    R["request on a lease socket"] --> A{"head within bounds and strict grammar?"}
    A -->|no| X1["grammar refusal"]
    A -->|yes| B{"lease in view and secret matches?"}
    B -->|"view ran out"| X2["503 lease_expired, Retry-After 2"]
    B -->|"lease not listed"| X3["lease_revoked"]
    B -->|"wrong secret"| X4["401 unauthorized"]
    B -->|yes| C{"query string?"}
    C -->|yes| X5["400 bad_request"]
    C -->|no| D{"route and grant"}
    D -->|"not started"| X6["lease_starting or lease_revoked"]
    D -->|"outside grants"| X7["outside_grant"]
    D -->|"operation not declared"| X8["405 method_not_allowed"]
    D -->|"body over limit"| X9["413 payload_too_large"]
    D -->|"2 per lease, 16 total, 128 MiB"| X10["busy, Retry-After 1"]
    D -->|"key bucket empty"| X11["rate_limited with Retry-After"]
    D -->|"body late"| X12["408 request_timeout"]
    D -->|"signer refuses"| X13["key_disabled, lease_starting or outside_pod"]
    D -->|"upstream fails"| X14["502 bad_gateway or 504 gateway_timeout"]
```

**What it shows.** The refusal constructors in `respond.rs` are the proxy's whole vocabulary (`crates/stratum-pod-proxy/src/respond.rs:52` to `crates/stratum-pod-proxy/src/respond.rs:178`). The default limits are 2 requests in flight per lease, 16 in all, 128 MiB of bodies held at once and 16 connections per socket (`crates/stratum-pod-proxy/src/limits.rs:70` to `crates/stratum-pod-proxy/src/limits.rs:77`). The signer's refusals map to three job-visible codes, and an unknown code or an unreachable signer becomes 502 (`crates/stratum-pod-proxy/src/handler.rs:558`). A 403 with the code `app_forbidden` does not come from the proxy. The gate answers it for an application key used on the wrong listener (`crates/stratum-gate/src/handler.rs:488`).

**Why it is this way.** Pressure is answered before the body is read, so a hostile job cannot make the proxy hold a large body it will then refuse (`crates/stratum-pod-proxy/src/handler.rs:303`). The token bucket is per application key and also in all, taken together as the gate takes them (`crates/stratum-pod-proxy/src/limits.rs:142`).

Each refusal takes its status from node-core's error-code table (`crates/stratum-pod-proxy/src/respond.rs:42`): `lease_revoked`, `outside_grant`, `key_disabled` and `outside_pod` are 403; `lease_starting`, `lease_expired` and `busy` are 503 (`crates/stratum-node-core/src/error_code.rs:97`, `crates/stratum-node-core/src/error_code.rs:145`).

## WK-06.4 Job environment

```mermaid
flowchart LR
    N["node, at job start"] --> E1["STRATUM_LEASE_SECRET<br/>64 hex"]
    N --> E2["STRATUM_LEASE_DEADLINE<br/>Unix seconds"]
    N --> E3["STRATUM_POD<br/>pod root path, not a URL"]
    N --> E4["STRATUM_INSTALLATION<br/>32 hex"]
    N --> E5["STRATUM_PERIOD<br/>number"]
    N --> E6["STRATUM_PERIOD_START and END<br/>scheduled only, both or neither"]
    E1 --> JE["JobEnvironment::from_lookup<br/>crates/stratum-node-sdk/src/env.rs:93"]
    E2 --> JE
    E3 --> JE
    E4 --> JE
    E5 --> JE
    E6 --> JE
    JE --> C["LeaseClient<br/>crates/stratum-node-sdk/src/client.rs:270"]
```

**What it shows.** Five names are required and two optional ones come as a pair in order. The pod path must be exactly the owner's pod root (`crates/stratum-node-sdk/src/env.rs:93`, `crates/stratum-node-sdk/src/env.rs:115`). The secret is the node's one lease-secret type, whose `Debug` shows it redacted, and a malformed value is named but never echoed (`crates/stratum-node-sdk/src/lib.rs:12`).

**Why it is this way.** The pod is a path, never a URL, so the job cannot be pointed at a different host. The proxy chooses the host from the canonical origin in its view (`crates/stratum-pod-proxy/src/view.rs:70`).

**Invariant:** an environment error names the variable and the problem, and never carries a value (`crates/stratum-node-sdk/src/env.rs:250`).

## WK-06.5 SDK client calls

```mermaid
sequenceDiagram
    autonumber
    participant J as job
    participant C as LeaseClient
    participant P as proxy
    J->>C: send request
    C->>P: new connection, Bearer secret, Connection close
    P-->>C: answer
    C->>C: classify the answer
    alt answer or refusal
        C-->>J: the answer, or an error that ends the job
    else retryable
        C->>C: wait 2, 4, 8, 16, then 30 s, or Retry-After if longer
        C->>C: stop if the wait passes the deadline less 60 s
        C->>P: a new request on a new connection
    end
    J->>C: report result
    C->>P: POST result
    P-->>C: acknowledgement
```

**What it shows.** One request is one connection and one signature, so a retry is always a new request (`crates/stratum-node-sdk/src/http.rs:262`). The retry table retries 502, 504, 429 and a 503 with one of six codes, and any 503 to a `HEAD`, which changes nothing (`crates/stratum-node-sdk/src/client.rs:34`, `crates/stratum-node-sdk/src/client.rs:100`). A 401, or a 403 with an error body, ends the job. An empty 403 is `not_granted` and a 507 is `insufficient_storage` (`crates/stratum-node-sdk/src/client.rs:112`). No retry starts later than 60 seconds before the lease deadline, so the job leaves time to report (`crates/stratum-node-sdk/src/client.rs:27`, `crates/stratum-node-sdk/src/client.rs:303`). The result report posts to the result path and treats only a 200 with an acknowledgement as success (`crates/stratum-node-sdk/src/client.rs:350`).

**Why it is this way.** After a 502, a 504 or a broken connection the outcome is unknown, so the retry is the same conditional request and the pod's `If-None-Match` or `If-Match` makes it safe (`crates/stratum-node-sdk/src/client.rs:270`). An identical repeat of a result is answered with the stored acknowledgement, so a lost answer costs no duplicate (`crates/stratum-node-sdk/src/client.rs:350`).

**Invariant:** the sidecar reverse call is never retried automatically after a delivery: an idle poll goes through the retry table, a reply goes once (`crates/stratum-node-sdk/src/client.rs:370`).

**Drift:** the library's account says the lease socket is "the one channel" a job has (`crates/stratum-node-sdk/src/lib.rs:6`). The same client also opens a tunnel through a second, read-only egress socket (`crates/stratum-node-sdk/src/client.rs:217`, `crates/stratum-node-sdk/src/egress.rs:10`).

## WK-06.6 View refresh and lease expiry

```mermaid
stateDiagram-v2
    [*] --> NoView
    NoView --> Fresh: first view applied
    Fresh --> Fresh: newer answer within 300 s
    Fresh --> Expired: 300 s since the poll was sent
    Expired --> Fresh: a newer answer applied
    Fresh --> Fresh: older revision, same epoch, ignored
```

**What it shows.** Each answer is good for the smaller of its stated `lease_secs` and 300 seconds, counted from the moment the poll was sent, not received (`crates/stratum-pod-proxy/src/view.rs:62`, `crates/stratum-pod-proxy/src/lib.rs:124`). A late answer is discarded and renews nothing (`crates/stratum-pod-proxy/src/poller.rs:91`). An answer of an older revision in the same epoch is not applied (`crates/stratum-pod-proxy/src/view.rs:115`). While expired every lookup returns `Expired` and every job request is refused (`crates/stratum-pod-proxy/src/view.rs:134`). After a failed poll the reconnect wait doubles from 100 ms to a ceiling of 5 seconds (`crates/stratum-pod-proxy/src/poller.rs:38`, `crates/stratum-pod-proxy/src/poller.rs:231`, `crates/stratum-pod-proxy/src/lib.rs:136`).

**Why it is this way.** The time is read before the poll leaves, so the lease can only be shorter than 300 seconds after the answer, never longer (`crates/stratum-pod-proxy/src/poller.rs:180`). The controller allows 10 seconds more before it counts a revocation enforced (`crates/stratum-pod-proxy/src/lib.rs:47`).

**Debt:** the poll deadline is tied to the gate's by a compile-time assertion that it equals the 30 second wait plus 15 seconds, so a change to the gate's constant breaks this crate's build (`crates/stratum-pod-proxy/src/lib.rs:115`, `crates/stratum-pod-proxy/src/lib.rs:118`).

**Open:** how the controller computes the lease view it sends, including which leases it lists, is on the controller side of the proxy socket and is not drawn here (`crates/stratum-pod-proxy/src/poller.rs:72`).
