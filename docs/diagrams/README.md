# Stratum Step 1 diagrams

The catalogued state of the Step 1 workspace: one topic per crate, two topics that follow a whole operation across crates, and one for the container deployment. Every diagram cites the code it was drawn from as `path:line` at the revision stamped in the topic's frontmatter, and every tension, debt item, doc drift, open question and invariant found on the way is marked in place and collected into [REGISTER.md](REGISTER.md).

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
| How the node runs in a container | [DEP-01 the container deployment](deploy/01-container-deployment.md) |
| What is known to be limited, contested or stale | [REGISTER.md](REGISTER.md) |
| What was decided, reversed or deferred, in order | [DECISIONS-TIMELINE.md](DECISIONS-TIMELINE.md) |

## Sources of intent

The contract is [`docs/expectations/step-1.md`](../expectations/step-1.md), including its "Contract changes" and "Wire shapes" sections. Design intent is in [`docs/design/`](../design/). Review findings and their dispositions are in [`docs/reviews/`](../reviews/), and fix reports in [`docs/evidence/step-1/`](../evidence/step-1/). Any of these documents that a topic cites is listed in its `sources:`, so it is checked at the topic's `verified_commit` like the code.

## Checking the corpus

The generator is copied into [`tools/`](tools/) with its vendored renderer, so the corpus checks itself without anything outside the repository. Run from the repository root:

```sh
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --cite-check --strict-citations
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --render
node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams          # regenerate the index, COVERAGE.md and REGISTER.md
```

`--cite-check` proves that a cited line exists at the stamped revision and is not blank. It cannot prove that the line supports the claim, and its symbol-span check understands TypeScript, not Rust, so every citation here was re-read by hand at the stamp. When a crate changes, re-read the cited symbols of each topic that lists it in `sources:`, then bump that topic's `verified_commit`. Leave untouched topics on their old stamp.

## Index

<!-- BEGIN GENERATED DIAGRAM INDEX -->
_9 topic files, 67 diagrams. Regenerate with_ `node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams`.

### published

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| PUB-01 | [stratum-node-core, identity, signed requests and the claim body](published/01-node-core.md) | 8 | classDiagram, flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D02, D10, D14 |
| PUB-02 | [stratum-node-config, the schema, preview and public hash](published/02-node-config.md) | 7 | classDiagram, flowchart | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D02, D08, D14 |
| PUB-03 | [The stratum operator client](published/03-node-cli.md) | 9 | flowchart, sequenceDiagram, stateDiagram-v2, classDiagram | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../crates/stratum-node-cli/README.md) | D02, D08, D12, D14 |

### node

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| NODE-01 | [The store, one SQLite file holding every durable fact](node/01-store.md) | 8 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md), [DDD.md](../../docs/design/DDD.md) | D06, D08, D13 |
| NODE-02 | [The signer, custody of the node key](node/02-signer.md) | 6 | classDiagram, flowchart, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D04, D08, D10, D12, D14 |
| NODE-03 | [The stratumd controller](node/03-controller.md) | 8 | flowchart, sequenceDiagram, stateDiagram-v2, classDiagram | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D02, D06, D08, D12 |

### flows

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| FLOW-01 | [The bootstrap claim end to end](flows/01-bootstrap-claim.md) | 8 | flowchart, sequenceDiagram | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D02, D10, D12 |
| FLOW-02 | [Backup and restore end to end](flows/02-backup-restore.md) | 8 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D06, D08, D12, D13, D14 |

### deploy

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| DEP-01 | [The Step 1 container image and compose project](deploy/01-container-deployment.md) | 5 | flowchart, sequenceDiagram | [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../deploy/README.md) | D01, D08, D12, D14 |
<!-- END GENERATED DIAGRAM INDEX -->
