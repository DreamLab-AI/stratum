# Stratum diagrams

The catalogued state of the workspace through Step 2: one topic per runtime crate (the end-to-end test crate has none; FLOW-03 draws what it exercises), three topics that follow a whole operation across crates, and one for the Step 1 container deployment. Every diagram cites the code it was drawn from as `path:line` at the revision stamped in the topic's frontmatter, and every tension, debt item, doc drift, open question and invariant found on the way is marked in place and collected into [REGISTER.md](REGISTER.md).

This corpus catalogues. It proposes no fixes and no roadmap. For each crate's purpose and public surface in plain terms, read the crate pages in [`../crates/`](../crates/) first.

## Where to start

| If you want to know | Read |
|---|---|
| How a fresh node becomes owned by one administrator | [FLOW-01 the bootstrap claim](flows/01-bootstrap-claim.md) |
| How a backup is made, protected and restored | [FLOW-02 backup and restore](flows/02-backup-restore.md) |
| What the daemon does at start and on each request | [NODE-03 the controller](node/03-controller.md) |
| What the published client libraries promise | [PUB-01 node core](published/01-node-core.md), [PUB-02 node config](published/02-node-config.md) |
| What the operator's `stratum` client checks | [PUB-03 the CLI](published/03-node-cli.md) |
| How state, replay and audit are stored | [NODE-01 the store](node/01-store.md) |
| How the node key is held and used | [NODE-02 the signer](node/02-signer.md) |
| How the node runs in a container | [DEP-01 the container deployment](deploy/01-container-deployment.md) (Step 1; the Step 2 networks and volumes are in [FLOW-03.11](flows/03-step2-system.md)) |
| What the gate checks on every remote request, in order | [NODE-04 the gate](node/04-gate.md) |
| How the pod server is started with registration closed | [NODE-05 the pod server's entrypoint](node/05-pod-launch.md) |
| How an invited person becomes a member with a pod, and how a node with pods is backed up and restored | [FLOW-03 Step 2 end to end](flows/03-step2-system.md) |
| What the administrator and tenant commands check | [PUB-03 the CLI](published/03-node-cli.md), panels 10 to 13 |
| What is known to be limited, contested or stale | [REGISTER.md](REGISTER.md) |
| What was decided, reversed or deferred, in order | [DECISIONS-TIMELINE.md](DECISIONS-TIMELINE.md) |

## Sources of intent

The contracts are [`docs/expectations/step-1.md`](../expectations/step-1.md) and [`docs/expectations/step-2.md`](../expectations/step-2.md), including their "Contract changes" and "Wire shapes" sections; Step 2 adds to Step 1 rather than replacing it. Design intent is in [`docs/design/`](../design/). Review findings and their dispositions are in [`docs/reviews/`](../reviews/), and fix and build reports in [`docs/evidence/step-1/`](../evidence/step-1/) and [`docs/evidence/step-2/`](../evidence/step-2/). Any of these documents that a topic cites is listed in its `sources:`, so it is checked at the topic's `verified_commit` like the code.

## Checking the corpus

The generator is copied into [`tools/`](tools/) with its vendored renderer, so the corpus checks itself without anything outside the repository. Run from the repository root:

```sh
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --cite-check --strict-citations
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --render
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams          # regenerate the index, COVERAGE.md and REGISTER.md
```

`--cite-check` proves that a cited line exists at the stamped revision and is not blank. It cannot prove that the line supports the claim, and its symbol-span check understands TypeScript, not Rust, so every citation here was re-read by hand at the stamp. When a crate changes, re-read the cited symbols of each topic that lists it in `sources:`, then bump that topic's `verified_commit`. Leave untouched topics on their old stamp. A panel whose recorded tension, drift or debt no longer holds is not edited to say so: it is frozen under a `> **Superseded** by … (frozen at …)` banner, its diagram citations are checked at the revision it was read at, and a successor panel describes the current code.

## Index

<!-- BEGIN GENERATED DIAGRAM INDEX -->
_12 topic files, 112 diagrams. Regenerate with_ `node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams`.

### published

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| PUB-01 | [stratum-node-core, identity, signed requests and the claim body](published/01-node-core.md) | 11 | classDiagram, flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D02, D10, D14 |
| PUB-02 | [stratum-node-config, the schema, preview and public hash](published/02-node-config.md) | 7 | classDiagram, flowchart | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D02, D08, D14 |
| PUB-03 | [The stratum operator client](published/03-node-cli.md) | 14 | flowchart, sequenceDiagram, stateDiagram-v2, classDiagram | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../crates/stratum-node-cli/README.md) | D02, D03, D04, D08, D12, D14 |

### node

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| NODE-01 | [The store, one SQLite file holding every durable fact](node/01-store.md) | 12 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md), [DDD.md](../../docs/design/DDD.md) | D03, D06, D08, D13 |
| NODE-02 | [The signer, custody of the node key](node/02-signer.md) | 6 | classDiagram, flowchart, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D04, D08, D10, D12, D14 |
| NODE-03 | [The stratumd controller](node/03-controller.md) | 13 | flowchart, sequenceDiagram, stateDiagram-v2, classDiagram | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D02, D03, D04, D06, D08, D12 |
| NODE-04 | [The stratum-gate request filter](node/04-gate.md) | 11 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D03, D04, D08 |
| NODE-05 | [stratum-pod-launch, the pod server's entrypoint](node/05-pod-launch.md) | 6 | sequenceDiagram, flowchart | [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D01, D03, D04 |

### flows

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| FLOW-01 | [The bootstrap claim end to end](flows/01-bootstrap-claim.md) | 8 | flowchart, sequenceDiagram | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D02, D10, D12 |
| FLOW-02 | [Backup and restore end to end](flows/02-backup-restore.md) | 8 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D06, D08, D12, D13, D14 |
| FLOW-03 | [Step 2 end to end, admission, quiesced backup, offline restore, deployment](flows/03-step2-system.md) | 11 | stateDiagram-v2, sequenceDiagram, flowchart | [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D03, D04, D06, D08, D14 |

### deploy

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| DEP-01 | [The Step 1 container image and compose project](deploy/01-container-deployment.md) | 5 | flowchart, sequenceDiagram | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../deploy/README.md) | D01, D08, D12, D14 |

### Superseded panels (frozen)

Frozen panels keep their heading and body as a record. The successor describes the current behaviour.

| Frozen panel | Current successor | Declared successor | At | Frozen at |
|--------------|-------------------|--------------------|----|-----------|
| [FLOW-03.10](flows/03-step2-system.md#flow-0310-the-deployment-the-contract-specifies) | [FLOW-03.11](flows/03-step2-system.md#flow-0311-the-deployment-as-shipped) |  | `ac0750d` | `9137098` |
| [NODE-01.1](node/01-store.md#node-011-what-the-file-holds) | [NODE-01.9](node/01-store.md#node-019-what-the-file-holds) |  | `9137098` | `d93cefc` |
| [NODE-01.2](node/01-store.md#node-012-the-fixed-order-inside-one-claim-transaction) | [NODE-01.10](node/01-store.md#node-0110-the-fixed-order-inside-one-claim-transaction) |  | `9137098` | `d93cefc` |
| [NODE-03.5](node/03-controller.md#node-035-how-an-applied-revision-becomes-active) | [NODE-03.12](node/03-controller.md#node-0312-how-an-applied-revision-becomes-active) |  | `9137098` | `d93cefc` |
| [NODE-03.8](node/03-controller.md#node-038-what-the-server-holds-in-memory) | [NODE-03.13](node/03-controller.md#node-0313-what-the-server-holds-in-memory) |  | `9137098` | `d93cefc` |
| [NODE-04.1](node/04-gate.md#node-041-the-order-a-pod-request-is-decided-in) | [NODE-04.11](node/04-gate.md#node-0411-the-order-a-pod-request-is-decided-in) |  | `ac0750d` | `9137098` |
| [PUB-03.2](published/03-node-cli.md#pub-032-commands-and-how-each-ends) | [PUB-03.10](published/03-node-cli.md#pub-0310-commands-and-how-each-ends) |  | `9137098` | `d93cefc` |
<!-- END GENERATED DIAGRAM INDEX -->
