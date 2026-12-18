---
id: ES-04
title: Deployment topologies
area: estate
governing: [docs/design/scope.md, docs/design/PRD.md, deploy/README.md, docs/design/ADR.md]
adrs: [D01, D05, D07, D08]
sources:
  - crates/stratum-deploy/tests/overlay.rs
  - crates/stratum-deploy/src/images.rs
  - crates/stratum-deploy/src/preflight.rs
  - deploy/compose.yml
  - deploy/compose.pods-only.yml
  - deploy/compose.federation.yml
  - deploy/compose.memory.yml
  - deploy/compose.egress.yml
  - deploy/compose.provider.yml
  - deploy/tenant-compose.yml
  - deploy/tenant-compose.gate.yml
  - deploy/gcpu/gcpu.toml
  - deploy/README.md
  - docs/design/ADR.md
verified_commit: 7a5c78f5f20c13357775017866943f16e854e03a
---
## For developers

A node is `deploy/compose.yml` (five long-running services) plus any number of overlay files layered on it with `-f`, and a second project on a separate daemon for the runner (`deploy/tenant-compose.yml:42`). The overlays are the shapes a node takes: pods-only removes the work plane, federation adds a LAN network and a CA mount, memory adds a Postgres service, egress adds the one service with a route out, and provider adds a socket bind. This topic maps each overlay against the base, what it adds or removes, and which combinations the files themselves forbid.

The records are D01 (Compose as the runtime, `docs/design/ADR.md:21`), D05 (one package and manifest contract, `docs/design/ADR.md:25`), D07 (federation, node to node only, `docs/design/ADR.md:27`) and D08 (operations, `docs/design/ADR.md:28`). It does not cover the Dockerfile targets (ES-01) or the host scripts that bring a project up (the operator topics).

## For the business

A node comes in sizes. The smallest only stores and serves members' files. A larger one also runs background jobs on a separate, locked-down engine. It can be paired with a second node so two organisations can exchange messages, given a private store for the assistant's memory, a controlled route to the outside for approved jobs, and a socket for a shared tool broker. Each extra is a separate switch that adds only what it names. Some switches cannot be combined, and the guided installer refuses those pairs instead of leaving a half-working node.

## ES-04.1 The base node project and its overlays

```mermaid
flowchart TB
    subgraph BASE["deploy/compose.yml, project stratum"]
        NODE["node<br/>deploy/compose.yml:63"]
        SIGNER["signer<br/>deploy/compose.yml:135"]
        GATE["gate<br/>deploy/compose.yml:168"]
        PROXY["proxy<br/>deploy/compose.yml:213"]
        POD["pod<br/>deploy/compose.yml:243"]
        ONES["one-offs behind profiles: restore, signer-recipients, keymove, purge<br/>deploy/compose.yml:279"]
    end
    subgraph TEN["deploy/tenant-compose.yml, project stratum-tenant, other daemon"]
        RUNNER["runner<br/>deploy/tenant-compose.yml:45"]
    end
    subgraph OVL["Overlays"]
        PO["pods-only<br/>deploy/compose.pods-only.yml:34"]
        FED["federation<br/>deploy/compose.federation.yml:64"]
        MEM["memory<br/>deploy/compose.memory.yml:7"]
        EGR["egress<br/>deploy/compose.egress.yml:53"]
        PRV["provider<br/>deploy/compose.provider.yml:5"]
        GAT["start gate, tenant project<br/>deploy/tenant-compose.gate.yml:27"]
    end
    NODE --- SIGNER
    NODE --- POD
    GATE --- POD
    PROXY --- GATE
    NODE -.- RUNNER
    PO -. removes work plane .-> BASE
    FED -. adds network and CA .-> NODE
    EGR -. adds service .-> BASE
    PRV -. adds env and bind .-> NODE
    MEM -. adds service only .-> BASE
    GAT -. adds env and two binds .-> RUNNER
```

**What it shows.** The base project has five services that run on `up` and four one-off services behind profiles that `up` never starts. The runner is in its own project because it runs on the tenant daemon as that daemon's user and is never started on the node's daemon (`deploy/tenant-compose.yml:1-3`). The two projects meet at bridge directories named by variables that Compose refuses to start without (`deploy/compose.yml:27-28`).

The tenant project has one overlay of its own, the job start gate (`deploy/tenant-compose.gate.yml:5`). It changes only the `runner` service: two environment variables (`deploy/tenant-compose.gate.yml:29-31`), the shim bound read-only and the release directory bound read-write, each at the same path inside the runner as on the host (`deploy/tenant-compose.gate.yml:32-43`). Both variables are required, so the overlay refuses to resolve without them. The README says nothing in the gate has been run on a host and that it stays off by default (`deploy/README.md:254`).

**Why it is this way.** D01 starts on Docker Compose and keeps the runner behind a trait with one Docker implementation (`docs/design/ADR.md:21`). The compose file leaves out `depends_on` so stopping the node alone leaves the gate and pod server running (`deploy/compose.yml:30-38`).

**Invariant:** the tenant project publishes no port and has no `depends_on` (`deploy/tenant-compose.yml:39`), and the runner has no network (`deploy/tenant-compose.yml:65`).

## ES-04.2 Pods-only

```mermaid
flowchart TB
    OV["pods-only overlay, named in STRATUM_NODE_OVERRIDES<br/>deploy/compose.pods-only.yml:9"]
    NC["node command replaced, drops two work flags<br/>deploy/compose.pods-only.yml:34"]
    NV["node volumes replaced, drops runner bridge and proxy-run<br/>deploy/compose.pods-only.yml:51"]
    GC["gate command replaced, no proxy listener<br/>deploy/compose.pods-only.yml:59"]
    GN["gate networks replaced, no proxy-gate<br/>deploy/compose.pods-only.yml:67"]
    PX["proxy put behind a profile nothing starts<br/>deploy/compose.pods-only.yml:77"]
    KEEP["node, signer, gate and pod keep running<br/>deploy/compose.pods-only.yml:1"]
    TST["cargo test overlay fails when overlay and base drift<br/>deploy/compose.pods-only.yml:29"]
    OV --> NC
    OV --> NV
    OV --> GC
    OV --> GN
    OV --> PX
    NC --> KEEP
    GC --> KEEP
    TST -.-> NC
```

**What it shows.** The overlay cannot delete a service, so it replaces lists with `!override` and parks the proxy behind a profile. It adds no port, network, volume or service (`deploy/compose.pods-only.yml:11`). The result is a node with no runner to reach and no workspace or job side at all (`deploy/compose.pods-only.yml:3-5`).

**Why it is this way.** Replacement needs Docker Compose 2.24.4 or later, since an older plugin would merge the lists and leave the work plane in, so the deploy tool checks the version (`deploy/compose.pods-only.yml:21-22`, `deploy/README.md:100`).

**Debt:** the overlay's node command and volumes are hand copies of the base file's, kept in step by a test and a comment (`deploy/compose.pods-only.yml:27-29`).

**Invariant:** the guided deploy refuses pods-only together with egress or federation (`crates/stratum-deploy/src/preflight.rs:389-401`), and refuses to build when the resolved configuration still holds any part of the work plane (`crates/stratum-deploy/src/images.rs:402-411`). The first overlay sets a variable the node refuses without the work flags, and the second replaces the whole command (`deploy/README.md:100`). A hand-run `docker compose` with both files is not checked.

## ES-04.3 A two-node federated pair

```mermaid
flowchart TB
    subgraph A["Node A project"]
        AN["node: joins federation network, mounts LAN CA read-only<br/>deploy/compose.federation.yml:46"]
        AF["federation network, bridge<br/>deploy/compose.federation.yml:72"]
        AS["signer, gate, pod, proxy, runner stay on isolated networks<br/>deploy/compose.federation.yml:4"]
    end
    subgraph B["Node B project, same overlay"]
        BN["node with the same flag and CA<br/>deploy/compose.federation.yml:42"]
    end
    RELAY["LAN TLS 1.3 Nostr relay<br/>deploy/compose.federation.yml:6"]
    ALIAS["administrator alias moved to the federation network<br/>deploy/compose.federation.yml:68"]
    AN --> AF
    AF --> RELAY
    BN --> RELAY
    AN --> ALIAS
    AS --- AN
```

**What it shows.** Only the controller joins the federation network. It reaches a LAN relay over TLS 1.3 and trusts a CA file mounted read-only. Each node uses the same overlay, so a pair is two projects, each with the CA of the relay. With the overlay, Docker forwards the published administrator port to the federation network, so the alias for the administrator listener moves there (`deploy/compose.federation.yml:51-56`).

**Why it is this way.** D07 sends federation node to node only, over an agreed peer transport, and uses two Stratum nodes for acceptance (`docs/design/ADR.md:15`, `docs/design/ADR.md:27`). The alias sits on the federation network only, so exactly one network carries it (`deploy/compose.federation.yml:55-56`).

**Debt:** the overlay repeats the full node command with one more flag (`deploy/compose.federation.yml:20-42`), so a flag added to the base command must be copied here by hand; `the_federation_overlay_command_is_the_base_command_plus_the_ca_flag` fails until it is (`crates/stratum-deploy/tests/overlay.rs:184`).

**Debt:** the placement of the published admin port depends on which network holds the default route, which the overlay does not set, and a new Docker release that changes it stops the admin port answering on host loopback after `up -d` (`deploy/compose.federation.yml:62-63`).

## ES-04.4 With the memory sidecar

```mermaid
flowchart TB
    PG["ruvector-postgres, image pinned by digest<br/>deploy/compose.memory.yml:8"]
    NET["memory-net, internal, zero published ports<br/>deploy/compose.memory.yml:28"]
    PW["admin password required from the environment<br/>deploy/compose.memory.yml:13"]
    VOL["memory-pg-data volume<br/>deploy/compose.memory.yml:15"]
    DB["per tenant database and least-privilege role<br/>deploy/compose.memory.yml:3"]
    SOCK["reached only through that tenant's stratum-memory socket<br/>deploy/compose.memory.yml:4"]
    PG --> NET
    PG --> PW
    PG --> VOL
    PG --> DB --> SOCK
```

**What it shows.** The overlay adds one service on one internal network and nothing else. Each tenant gets a database and a role, and is reached through that tenant's memory socket (`deploy/compose.memory.yml:3-4`). The overlay itself touches neither the node nor any other service.

**Why it is this way.** The header names Step 4c and requirement R13 and says the store is the default external memory sidecar (`deploy/compose.memory.yml:1`). Image and digest are pinned in the file (`deploy/compose.memory.yml:8`), as D01 requires of images (`docs/design/ADR.md:21`).

**Open:** the only service that joins `memory-net` here is the database (`deploy/compose.memory.yml:17`), so this overlay does not show which process holds the per-tenant roles or how the tenant socket reaches the network, and the provider overlay's comment refers to memory options in the node command that this overlay does not add (`deploy/compose.provider.yml:2`).

## ES-04.5 With a model provider and egress

```mermaid
flowchart TB
    subgraph EG["compose.egress.yml"]
        EJ["egress-jobs, user 65532, read-only, all capabilities dropped<br/>deploy/compose.egress.yml:60"]
        EO["egress-out, the only network with a route out<br/>deploy/compose.egress.yml:89"]
        ER["egress-run volume, read-only for egress-jobs<br/>deploy/compose.egress.yml:82"]
        NB["node binds egress.sock in egress-run, mode 0600<br/>deploy/compose.egress.yml:49"]
        BR["egress bridge bind, written by the runner's directories<br/>deploy/compose.egress.yml:84"]
        HA["host addresses given so LAN tunnels to the host are refused<br/>deploy/compose.egress.yml:75"]
    end
    subgraph PV["compose.provider.yml"]
        PE["STRATUM_PROVIDER_SOCKET env on node<br/>deploy/compose.provider.yml:6"]
        PB["read-only bind of the broker directory<br/>deploy/compose.provider.yml:9"]
    end
    subgraph GP["deploy/gcpu/gcpu.toml"]
        GS["hub server entry, per_connection, one connection<br/>deploy/gcpu/gcpu.toml:6"]
        GM["socket mode 600, owner set by the operator<br/>deploy/gcpu/gcpu.toml:3"]
    end
    NB --> ER --> EJ --> EO
    BR --> EJ
    HA --> EJ
    PE --> PB
    GS --> GM
```

**What it shows.** Egress adds one service that holds nothing but its network and two directories. It mounts neither the lease bridge, the keys, the secrets nor any signer socket, so it holds no key and no lease secret (`deploy/compose.egress.yml:15-20`). The provider overlay adds one environment variable and one read-only bind of a broker directory on the node and nothing else. The gcpu file is a hub server entry, not a compose overlay: one connection at a time, over a socket in a directory owned by the operator's uid.

**Why it is this way.** With the overlay but with external egress disabled in configuration, the service runs and every lease is refused everything (`deploy/compose.egress.yml:9-12`). The bridge is a separate directory because a process that faces the outside must not be able to write where the lease sockets are (`deploy/compose.egress.yml:36-38`).

**Debt:** narrowing what the egress service itself may reach is left to the host firewall, and the file records that a host run found the host's own private ports reachable from `egress-out` (`deploy/compose.egress.yml:24-28`).

The `gcpu.toml` file ships `socket_owner = 1000` as a placeholder for the operator's uid (`deploy/gcpu/gcpu.toml:1-3`); OP-06 records it.

## ES-04.6 Which overlay adds which service

```mermaid
flowchart TB
    subgraph ADDS["Adds"]
        A1["federation: network federation, CA bind, one flag<br/>deploy/compose.federation.yml:42"]
        A2["memory: service ruvector-postgres, network memory-net<br/>deploy/compose.memory.yml:7"]
        A3["egress: service egress-jobs, network egress-out, volume egress-run<br/>deploy/compose.egress.yml:53"]
        A4["provider: environment variable and a bind on node<br/>deploy/compose.provider.yml:5"]
        A5["start gate, tenant project: two variables and two binds on runner<br/>deploy/tenant-compose.gate.yml:27"]
    end
    subgraph REMOVES["Removes"]
        R1["pods-only: two node flags, two node mounts, proxy listener, proxy service<br/>deploy/compose.pods-only.yml:34"]
    end
    subgraph RULES["Combination rules in the files"]
        X1["pods-only with egress is refused<br/>deploy/README.md:100"]
        X2["pods-only with federation is refused<br/>deploy/README.md:100"]
        X3["federation replaces the node command and its networks, so list it before overlays that add networks<br/>deploy/compose.federation.yml:60"]
    end
    A1 --> X3
    R1 --> X1
    R1 --> X2
```

**What it shows.** Four node overlays add and one removes, and a fifth overlay adds to the runner in the tenant project (`deploy/tenant-compose.gate.yml:27-43`). The rules about combining them live in comments and in the README, not in the compose files: federation drops any node network an earlier overlay added, so it is listed before such an overlay (`deploy/compose.federation.yml:60-61`), and the guided flow refuses pods-only with egress or federation (`deploy/README.md:100`).

**Why it is this way.** Compose merges `networks` by key, which would keep the base alias on `node-edge`, and an older plugin would merge the lists and leave the work plane in, so the overlays that must replace use `!override` (`deploy/compose.federation.yml:56-58`).

**Open:** whether any check enforces the order of the overlays that add to the node (egress, memory, provider) relative to federation, which drops any node network an earlier overlay added (`deploy/compose.federation.yml:60-61`). The pods-only conflicts are refused by the guided flow (`crates/stratum-deploy/src/preflight.rs:389-401`); for the rest the only statement is prose (`deploy/README.md:100`).
