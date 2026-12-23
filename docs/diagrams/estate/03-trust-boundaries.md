---
id: ES-03
title: Trust boundaries
area: estate
governing: [docs/design/ADR.md, SECURITY.md]
adrs: [D04, D09, D12, D14]
sources:
  - deploy/README.md
  - deploy/host/stratum-host.sh
  - deploy/compose.yml
  - deploy/tenant-compose.yml
  - docs/design/ADR.md
  - SECURITY.md
  - crates/stratum-gate/src/lib.rs
  - crates/stratum-signer/src/lib.rs
  - crates/stratum-signer/src/server.rs
  - crates/stratum-runner/src/start_gate.rs
  - crates/stratum-pod-proxy/src/lib.rs
  - crates/stratum-egress/src/lib.rs
  - crates/stratum-egress/src/bin/stratum_egress_proxy.rs
  - crates/stratum-hub/src/lib.rs
  - crates/stratum-gateway/src/lib.rs
verified_commit: 1cef32058feffe5a6c69add38b68809b861247d9
---
## For developers

This topic maps who can reach what on a node, which process holds which secret, and what the operator can and cannot see. The node project is five long-running services on private Compose networks, each with the same hardening block (`deploy/compose.yml:52`); the runner lives in a second project on a different Docker daemon (`deploy/tenant-compose.yml:45`). The compose file's own footer table is the statement of intent for the network graph (`deploy/compose.yml:409`), and this topic checks the graph against the service definitions rather than repeating it.

D04 owns resource authority and signing custody (`docs/design/ADR.md:28`), D12 owns operator trust (`docs/design/ADR.md:42`) and D14 owns cryptographic posture (`docs/design/ADR.md:57`). It does not cover key algorithms, which ES-07 inventories, or the gate's request ladder, which ES-02 traces.

## For the business

A member's data sits in a store that nothing on the internet can reach directly. The only public-facing door checks who is asking, and every other part of the node is on a private network with no route to the internet or to the parts it has no reason to talk to. A member's workspace reaches the web only through a proxy that, by default, allows a fixed list of sites; the operator of a single-person node can open it to any public site, which is wrong for a node with other members. The keys that sign for the node live in one small service with no network at all. Background jobs run in a separate, locked-down container system and can only talk to the node through a single narrow channel each. The administrator can still read everything on the machine, including backups. The design says so plainly and does not claim otherwise: ownership is enforced by policy, key custody and an audit trail, and is not confidentiality against the operator.

## ES-03.1 Network and container boundary map

```mermaid
flowchart TB
    HOST["host loopback, ports published on 127.0.0.1 only<br/>deploy/compose.yml:99"]
    subgraph EDGE["Edge networks, masquerade off"]
        GE["gate-edge<br/>deploy/compose.yml:448"]
        NE["node-edge<br/>deploy/compose.yml:451"]
    end
    subgraph INT["Internal networks, no route out"]
        GP["gate-pod<br/>deploy/compose.yml:442"]
        NP["node-pod<br/>deploy/compose.yml:444"]
        PG["proxy-gate<br/>deploy/compose.yml:446"]
    end
    GATE["gate: member listener on gate-edge,<br/>proxy listener on proxy-gate<br/>deploy/compose.yml:200"]
    NODE["node: administrator listener on node-edge<br/>deploy/compose.yml:126"]
    POD["pod server, no published port<br/>deploy/compose.yml:265"]
    PROXY["pod proxy, proxy-gate only<br/>deploy/compose.yml:240"]
    SIGN["signer, network_mode none<br/>deploy/compose.yml:143"]
    RUN["runner, network_mode none, other daemon<br/>deploy/tenant-compose.yml:65"]
    HOST --> GE --> GATE
    HOST --> NE --> NODE
    GATE --> GP --> POD
    NODE --> NP --> POD
    PROXY --> PG --> GATE
    SIGN -.- PROXY
    RUN -.- NODE
```

**What it shows.** Five networks and two services with no network. The gate is on three networks, each carrying one purpose: the member listener on `gate-edge`, the pod upstream on `gate-pod`, the application listener on `proxy-gate`. The node and the gate share no network and talk only over Unix sockets in the run volume (`deploy/compose.yml:199`). The signer and the runner reach the rest only over sockets (dotted lines).

**Why it is this way.** Each listener is bound to the address it has on one network, through an alias that exists on that network alone, because a listener on every address let the pod server send a loopback `Host` header and be answered (`deploy/compose.yml:424-428`). D04 binds the pod server to the internal network only (`docs/design/ADR.md:28`).

**Invariant:** the gate refuses a non-loopback listen address unless the private-network flag is set (`crates/stratum-gate/src/lib.rs:1004`), and the compose file sets that flag for both services (`deploy/compose.yml:188`, `deploy/compose.yml:85`), so inside the containers the barrier is the network bind through an alias and not the loopback rule.

**Invariant:** the pod server mounts no socket to the node and publishes no port, so the node dials the pod and never the reverse (`deploy/compose.yml:263-267`); what stops the pod reaching the node is that the node's administrator listener binds only the `node-admin-listener` alias on `node-edge` (`deploy/compose.yml:77-85`).

## ES-03.2 Which process holds which key

```mermaid
flowchart TB
    subgraph SG["Signer: the only holder of node and application keys"]
        K["keys volume: keystore version 2<br/>deploy/compose.yml:159"]
        S["secrets volume: its own age identity, members secrets<br/>deploy/compose.yml:164"]
    end
    subgraph NO["Node controller"]
        NK["never mounts keys, holds signer-admin read-only<br/>deploy/compose.yml:109"]
        CT["control volume, writes pod admin key and origin<br/>deploy/compose.yml:107"]
    end
    subgraph PO["Pod server"]
        PA["control volume read-only: reads admin key<br/>deploy/compose.yml:263"]
    end
    subgraph GA["Gate"]
        GN["no key, no database, no state volume<br/>crates/stratum-gate/src/lib.rs:4"]
    end
    subgraph HW["Host daemons"]
        HK["hub: credentials in a root-owned file<br/>crates/stratum-hub/src/lib.rs:6"]
        GK["gateway: route keys in root-owned files<br/>crates/stratum-gateway/src/lib.rs:7"]
    end
    TEN["tenant sovereign keys stay on the tenant client<br/>docs/design/ADR.md:28"]
    SG --- NO
    NO --> PO
```

**What it shows.** Custody splits four ways. The signer holds node and per-installation application keys and mounts the only volumes that carry them. The controller never mounts keys and reaches the signer over a read-only admin socket, while it writes the pod server's admin key and origin to the control volume that the pod server reads. The gate holds no key at all. The two host daemons for workspaces keep upstream credentials in root-owned files outside any container. Tenant keys never reach the node.

**Why it is this way.** D04 states that the signer holds only node and application keypairs and never tenant keys (`docs/design/ADR.md:28`). The signer's secrets volume is mounted by no other service, and the export and backup carry nothing from it (`deploy/compose.yml:161-163`).

**Invariant:** the signer's process has no network, so a key cannot leave over a connection it opens itself (`deploy/compose.yml:143`).

## ES-03.3 Socket and permission map

```mermaid
flowchart TB
    SADM["signer-admin.sock for the controller<br/>crates/stratum-signer/src/lib.rs:9"]
    SAPP["signer-app.sock for the pod proxy, one route<br/>crates/stratum-signer/src/lib.rs:12"]
    MODE["both sockets mode 0600, placed by rename<br/>crates/stratum-signer/src/server.rs:41"]
    PRX["proxy.sock bound by controller, mode 0600, proxy reads<br/>deploy/compose.yml:114"]
    LSE["lease directory 0750, pod.sock 0660 per lease<br/>crates/stratum-pod-proxy/src/lib.rs:7"]
    RUNS["runner.sock made by runner, mode 0660<br/>deploy/tenant-compose.yml:95"]
    RUNV["run volume mounted read-only by the gate<br/>deploy/compose.yml:199"]
    DOCK["tenant Docker socket mounted into the runner only<br/>deploy/tenant-compose.yml:92"]
    SADM --> MODE
    SAPP --> MODE
    LSE --> PRX
    RUNS --> DOCK
    RUNV --> PRX
```

**What it shows.** Every cross-process channel is a Unix socket with a stated mode and a stated set of mounting services. Every route of one signer socket is 404 on the other (`crates/stratum-signer/src/lib.rs:13`). Each job mounts only its own lease directory (`deploy/compose.yml:235`). The gate mounts the run volume read-only, so it can connect to the controller's sockets and cannot remove or replace them (`deploy/compose.yml:196-199`).

**Why it is this way.** The signer's source comment says the signer, controller and proxy all run as one user, so the file mode alone does not separate them and each socket's volume is mounted only where it must be reached (`crates/stratum-signer/src/server.rs:38-40`).

**Invariant:** the signer, controller and proxy run as one user, so the 0600 mode separates nothing between them and the separation is which volume each service mounts, which the compose file sets and the signer does not enforce (`crates/stratum-signer/src/server.rs:38-41`, `deploy/compose.yml:231-232`).

The lease and runner sockets are set to 0660 (`deploy/tenant-compose.yml:95`, `crates/stratum-pod-proxy/src/lib.rs:8`); who may connect is decided by named ACL entries that the host script's item 6 sets on each bridge, not by a group (`deploy/host/stratum-host.sh:1655-1660`, `deploy/README.md:231`).

The runner's optional job start gate widens the list of what a job can mount. It is off by default and the README says that nothing in it has been run on a host (`deploy/README.md:254`). With it on, a job's container also has the shim and a release directory bound in, which the operator installs on the host and layers in through `deploy/tenant-compose.gate.yml` so that the runner and the tenant daemon see the same paths (`deploy/README.md:260-262`).

A gated job sees only its own lease's release subdirectory, and sees it read-only: the runner binds the shim and that one subdirectory into the job, both read-only (`crates/stratum-runner/src/start_gate.rs:345`, `crates/stratum-runner/src/start_gate.rs:354`). The README does not say this; it says only that the runner makes a subdirectory per lease and that nothing else may write there (`deploy/README.md:260`).

## ES-03.4 The workspace with no network and its host sockets

```mermaid
flowchart TB
    WS["workspace container, network_mode none<br/>crates/stratum-hub/src/lib.rs:4"]
    subgraph HOSTD["Host daemons, outside the container"]
        HUB["hub: stdio MCP servers over sockets<br/>crates/stratum-hub/src/lib.rs:1"]
        GWY["gateway: one socket per member, model keys<br/>crates/stratum-gateway/src/lib.rs:8"]
        EGR["egress: CONNECT proxy over sockets, allowlist by default,<br/>any public host if the operator opts in<br/>crates/stratum-egress/src/lib.rs:1"]
    end
    ID["identity is the socket the request came in on<br/>crates/stratum-gateway/src/lib.rs:13"]
    ROUTE["model must be on a granted route, else 404<br/>crates/stratum-gateway/src/lib.rs:15"]
    CONS["remote route needs a consent record<br/>crates/stratum-gateway/src/lib.rs:20"]
    BUD["budget reserved before the upstream call<br/>crates/stratum-gateway/src/lib.rs:22"]
    ALLOW["hub forwards an allowlist of request methods only<br/>crates/stratum-hub/src/lib.rs:18"]
    WS --> HUB
    WS --> GWY
    WS --> EGR
    GWY --> ID --> ROUTE --> CONS --> BUD
    HUB --> ALLOW
```

**What it shows.** A workspace has no network. Its three ways out are sockets in a directory mounted into it: MCP servers through the hub, models and, since D27, the tools of a tool server through the gateway (`crates/stratum-gateway/src/lib.rs:35`), and a proxy through the egress daemon that allows listed hosts only, unless the operator has opted into any public host. The gateway reads identity from the socket, never from the request, and checks route, consent and budget in that order before it connects upstream.

**Why it is this way.** Holding upstream credentials in host files lets the workspace run with none (`crates/stratum-hub/src/lib.rs:1-2`). The hub answers `initialize` itself and forwards no client notifications, because resident servers are shared by every client (`crates/stratum-hub/src/lib.rs:15-18`).

The egress allowlist is the default, not a fixed property. Since the 19 December amendment to D09 (`docs/design/ADR.md:17`), a single-operator node may start the proxy with `--allow-any-public-host`: any host name then passes the name check, while IP literals stay refused, the port list still applies and only public addresses are dialled after resolution (`crates/stratum-egress/src/bin/stratum_egress_proxy.rs:4-8`, `:73`). The amendment calls the mode wrong for a node that hosts other members, because it opens every member's workspace; nothing in the proxy refuses it on such a node.

**Debt:** the egress crate's module documentation is two lines (`crates/stratum-egress/src/lib.rs:1-2`), so its allowlist and address filtering rules are stated in code and tests rather than in the crate's own front matter.

## ES-03.5 Operator reach

```mermaid
flowchart TB
    OP["administrator: root on the host<br/>docs/design/ADR.md:42"]
    BK["holds backups containing every pod<br/>docs/design/ADR.md:42"]
    ADM["administrator listener, loopback publish only<br/>deploy/compose.yml:99"]
    NODEPODS["node mounts pod data read-only for backup<br/>deploy/compose.yml:111"]
    TLS["TLS terminator for the public origin can read traffic in transit<br/>docs/design/ADR.md:42"]
    OOS["root on the host and the operator are trusted parties<br/>SECURITY.md:16"]
    NOT["not confidentiality against the operator<br/>docs/design/ADR.md:42"]
    OP --> BK
    OP --> ADM
    ADM --> NODEPODS
    OP --> NOT
    TLS --> NOT
    NOT --> OOS
```

**What it shows.** The operator can read every pod through the host and through backups. A second party, the TLS terminator for the public origin, can read pod traffic in transit. The node enforces ownership by policy, custody and an audit trail, and the security policy records both parties as trusted, so a report that depends on either is design feedback and not a vulnerability (`SECURITY.md:16`).

**Why it is this way.** D12 says to state this at invitation and to review it if client-side encryption of pod content becomes a requirement (`docs/design/ADR.md:42`).

**Open:** whether client-side encryption of pod content becomes a requirement, which D12 leaves as a review trigger and not a decision (`docs/design/ADR.md:42`).

## ES-03.6 What a compromised component reaches

```mermaid
flowchart TB
    JOB["a compromised job<br/>no network, its own lease socket only<br/>crates/stratum-pod-proxy/src/lib.rs:5"]
    PXY["a compromised pod proxy<br/>proxy-gate, signer-app, lease bridge<br/>deploy/compose.yml:231"]
    GTE["a compromised gate<br/>sockets in run read-only, gate-pod, proxy-gate<br/>deploy/compose.yml:199"]
    PDS["a compromised pod server<br/>pods volume, control read-only, gate-pod, node-pod<br/>deploy/compose.yml:263"]
    SGN["a compromised signer<br/>keys and secrets volumes, no network<br/>deploy/compose.yml:159"]
    NDE["a compromised node controller<br/>state, run, control, proxy-run, signer-admin<br/>deploy/compose.yml:105"]
    JOB -->|hash checked secret, then grant| PXY
    PXY -->|signs only within an open window| SGN
    PXY --> GTE
    GTE --> PDS
    NDE --> SGN
```

**What it shows.** Each box lists what that component's mounts and networks give it. A job reaches only its own lease socket, and the proxy lets it act only within the lease's grant and secret. The proxy can ask the signer to sign as an application key only within an open window (`crates/stratum-signer/src/lib.rs:12-13`). The controller can administer the signer but mounts no key (`deploy/compose.yml:109`).

**Why it is this way.** The aim is that no service can reach one it has no reason to talk to (`deploy/compose.yml:11`). D04 chose a separate gate binary so controller restarts do not interrupt pod traffic (`docs/design/ADR.md:28`).

The compose file records that `depends_on` is deliberately absent and that the node must stay up while the signer is down (`deploy/compose.yml:30-44`), so a degraded signer is a designed state and not an exception.
