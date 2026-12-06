# Stratum diagrams

The catalogued state of the workspace through Step 3a, Step 3b-1 and Step 3b-2: one topic per runtime crate (the end-to-end test crate has none; the flow topics draw what it exercises), seven topics that follow a whole operation or a whole step across crates, and two for the container deployment. The Step 3b-2 end-to-end suites run the real binaries against a fake Docker engine. Most topics describe Wave 1. NODE-07 includes the reviewed proxy behaviour. The [two-daemon trial](../evidence/step-3/step-3b2-host-trial.md) covers isolated jobs. The later [workspace trial](../evidence/step-3/step-3b3-host-trial.md) covers real slots, beyond the revisions drawn here. Every diagram cites the code it was drawn from as `path:line` at the revision stamped in the topic's frontmatter, and every tension, debt item, doc drift, open question and invariant found on the way is marked in place and collected into [REGISTER.md](REGISTER.md).

This corpus catalogues. It proposes no fixes and no roadmap. For each crate's purpose and public surface in plain terms, read the crate pages in [`../crates/`](../crates/) first.

## Where to start

| If you want to know | Read |
|---|---|
| How a fresh node becomes owned by one administrator | [FLOW-01 the bootstrap claim](flows/01-bootstrap-claim.md) |
| How a backup is made, protected and restored | [FLOW-02 backup and restore](flows/02-backup-restore.md); the signer's part in [FLOW-05 key custody](flows/05-key-custody.md) |
| What the daemon does at start and on each request | [NODE-03 the controller](node/03-controller.md) |
| What the published client libraries promise | [PUB-01 node core](published/01-node-core.md), [PUB-02 node config](published/02-node-config.md) |
| What the operator's `stratum` client checks | [PUB-03 the CLI](published/03-node-cli.md) |
| How state, replay and audit are stored | [NODE-01 the store](node/01-store.md) |
| How the node key and application keys are held and used | [NODE-02 the signer](node/02-signer.md), [FLOW-05 key custody](flows/05-key-custody.md) |
| How the node runs in containers, with which networks, volumes and one-off services | [DEP-01 the container deployment](deploy/01-container-deployment.md) |
| What the gate checks on every remote request, in order | [NODE-04 the gate](node/04-gate.md) |
| How the pod server is started with registration closed | [NODE-05 the pod server's entrypoint](node/05-pod-launch.md) |
| How an invited person becomes a member with a pod, and how a node with pods is backed up and restored | [FLOW-03 Step 2 end to end](flows/03-step2-system.md) |
| What the administrator and tenant commands check | [PUB-03 the CLI](published/03-node-cli.md) |
| How a member is suspended, resumed, archived, removed, purged and admitted again | [FLOW-04 the member lifecycle](flows/04-member-lifecycle.md) |
| How the Step 3 processes, sockets and networks fit together | [FLOW-06 Step 3 end to end](flows/06-step3-system.md) |
| How an application is approved, installed, run and stopped, end to end | [FLOW-07 Step 3b-2 end to end](flows/07-step3b2-system.md) |
| How the controller schedules, claims, launches and enforces work | [NODE-09 the work engine](node/09-work-engine.md) |
| What a job's request passes on its lease socket | [NODE-07 the pod proxy](node/07-pod-proxy.md) |
| How a job container is built, limited and stopped | [NODE-06 the runner](node/06-runner.md) |
| What a job sees, and what the report application does | [NODE-08 the job library and the report](node/08-sdk-report.md) |
| How the proxy, the tenant project and the host installer are deployed | [DEP-02 the Step 3b-2 deployment](deploy/02-step3b2-deployment.md) |
| What is known to be limited, contested or stale | [REGISTER.md](REGISTER.md) |
| What was decided, reversed or deferred, in order | [DECISIONS-TIMELINE.md](DECISIONS-TIMELINE.md) |

## Sources of intent

The contracts are [`docs/expectations/step-1.md`](../expectations/step-1.md), [`docs/expectations/step-2.md`](../expectations/step-2.md), [`docs/expectations/step-3a.md`](../expectations/step-3a.md) and the 3b-1 and 3b-2 parts of [`docs/expectations/step-3b.md`](../expectations/step-3b.md) (revision 2), with the Step 3b-2 build plan [`docs/evidence/step-3/step-3b2-plan.md`](../evidence/step-3/step-3b2-plan.md), including their "Contract changes" and "Wire shapes" sections; each step adds to the one before rather than replacing it. Design intent is in [`docs/design/`](../design/). Review findings and their dispositions are in [`docs/reviews/`](../reviews/), and fix and build reports in [`docs/evidence/step-1/`](../evidence/step-1/), [`docs/evidence/step-2/`](../evidence/step-2/) and [`docs/evidence/step-3/`](../evidence/step-3/). Any of these documents that a topic cites is listed in its `sources:`, so it is checked at the topic's `verified_commit` like the code.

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
_21 topic files, 267 diagrams. Regenerate with_ `node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams`.

### published

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| PUB-01 | [stratum-node-core, identity, signed requests and the claim body](published/01-node-core.md) | 18 | classDiagram, flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [ADR.md](../../docs/design/ADR.md) | D02, D10, D14 |
| PUB-02 | [stratum-node-config, the schema, preview and public hash](published/02-node-config.md) | 10 | classDiagram, flowchart | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [ADR.md](../../docs/design/ADR.md) | D02, D08, D14 |
| PUB-03 | [The stratum operator client](published/03-node-cli.md) | 20 | flowchart, sequenceDiagram, stateDiagram-v2, classDiagram | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../crates/stratum-node-cli/README.md) | D02, D03, D04, D08, D12, D14 |

### node

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| NODE-01 | [The store, one SQLite file holding every durable fact](node/01-store.md) | 22 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md), [DDD.md](../../docs/design/DDD.md) | D03, D04, D06, D08, D13 |
| NODE-02 | [The signer, custody of every node-held key](node/02-signer.md) | 16 | classDiagram, flowchart, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D04, D08, D10, D12, D14 |
| NODE-03 | [The stratumd controller](node/03-controller.md) | 23 | flowchart, sequenceDiagram, stateDiagram-v2, classDiagram | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D02, D03, D04, D06, D08, D12 |
| NODE-04 | [The stratum-gate request filter](node/04-gate.md) | 18 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D03, D04, D08 |
| NODE-05 | [stratum-pod-launch, the pod server's entrypoint](node/05-pod-launch.md) | 6 | sequenceDiagram, flowchart | [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D01, D03, D04 |
| NODE-06 | [The stratum-runner and the fake container engine](node/06-runner.md) | 9 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D05, D08 |
| NODE-07 | [The stratum-pod-proxy, one socket per lease](node/07-pod-proxy.md) | 11 | flowchart, sequenceDiagram | [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D04, D05 |
| NODE-08 | [The job library and the report and probe applications](node/08-sdk-report.md) | 8 | flowchart, sequenceDiagram | [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D05 |
| NODE-09 | [The controller's work engine, proxy view and enforcement](node/09-work-engine.md) | 13 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D04, D06 |

### flows

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| FLOW-01 | [The bootstrap claim end to end](flows/01-bootstrap-claim.md) | 11 | flowchart, sequenceDiagram | [step-1.md](../../docs/expectations/step-1.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D02, D10, D12 |
| FLOW-02 | [Backup and restore end to end](flows/02-backup-restore.md) | 10 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-1.md](../../docs/expectations/step-1.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D06, D08, D12, D13, D14 |
| FLOW-03 | [Step 2 end to end, admission, quiesced backup, offline restore, deployment](flows/03-step2-system.md) | 12 | stateDiagram-v2, sequenceDiagram, flowchart | [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D03, D04, D06, D08, D14 |
| FLOW-04 | [Member lifecycle end to end, suspension, enforcement, archive, removal, purge, re-admission](flows/04-member-lifecycle.md) | 10 | stateDiagram-v2, flowchart, sequenceDiagram | [step-3a.md](../../docs/expectations/step-3a.md), [step-2.md](../../docs/expectations/step-2.md), [ADR.md](../../docs/design/ADR.md) | D04, D06, D08, D10, D12 |
| FLOW-05 | [Key custody behind the signer end to end](flows/05-key-custody.md) | 12 | flowchart, sequenceDiagram | [step-3b.md](../../docs/expectations/step-3b.md), [step-1.md](../../docs/expectations/step-1.md), [ADR.md](../../docs/design/ADR.md) | D05, D08, D12, D14 |
| FLOW-06 | [The Step 3 system as built, processes, sockets, keys, the directory and two requests across it](flows/06-step3-system.md) | 10 | flowchart, sequenceDiagram | [step-3a.md](../../docs/expectations/step-3a.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D04, D05, D06, D14 |
| FLOW-07 | [Step 3b-2 end to end, from an approved application to a stopped job](flows/07-step3b2-system.md) | 9 | flowchart, sequenceDiagram | [step-3b.md](../../docs/expectations/step-3b.md), [step-3b2-plan.md](../../docs/evidence/step-3/step-3b2-plan.md), [ADR.md](../../docs/design/ADR.md) | D04, D05, D06 |

### deploy

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| DEP-01 | [The Step 3b-1 container images and compose project](deploy/01-container-deployment.md) | 12 | flowchart, sequenceDiagram | [step-1.md](../../docs/expectations/step-1.md), [step-2.md](../../docs/expectations/step-2.md), [step-3a.md](../../docs/expectations/step-3a.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../deploy/README.md) | D01, D08, D12, D14 |
| DEP-02 | [The Step 3b-2 deployment, the proxy service, the tenant project and the host installer](deploy/02-step3b2-deployment.md) | 7 | flowchart | [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md), [README.md](../../deploy/README.md) | D01, D08 |

### Superseded panels (frozen)

Frozen panels keep their heading and body as a record. The successor describes the current behaviour.

| Frozen panel | Current successor | Declared successor | At | Frozen at |
|--------------|-------------------|--------------------|----|-----------|
| [DEP-01.1](deploy/01-container-deployment.md#dep-011-where-each-binarys-code-comes-from) | [DEP-02.2](deploy/02-step3b2-deployment.md#dep-022-where-each-binarys-code-comes-from) | `DEP-01.6` | `ba06669` | `d93cefc` |
| [DEP-01.2](deploy/01-container-deployment.md#dep-012-the-two-image-stages-and-what-reaches-the-runtime) | [DEP-02.1](deploy/02-step3b2-deployment.md#dep-021-eight-runtime-images-from-one-dockerfile) | `DEP-01.7` | `ba06669` | `d93cefc` |
| [DEP-01.3](deploy/01-container-deployment.md#dep-013-why-a-non-loopback-bind-is-still-loopback-only) | [DEP-01.12](deploy/01-container-deployment.md#dep-0112-why-a-non-loopback-bind-is-still-loopback-only-with-both-mappings-under-test) |  | `a2ca3af` | `ba06669` |
| [DEP-01.6](deploy/01-container-deployment.md#dep-016-where-each-binarys-code-comes-from-and-what-pins-it) | [DEP-02.2](deploy/02-step3b2-deployment.md#dep-022-where-each-binarys-code-comes-from) |  | `7b9c652` | `aff3114` |
| [DEP-01.7](deploy/01-container-deployment.md#dep-017-three-runtime-images-from-one-dockerfile) | [DEP-02.1](deploy/02-step3b2-deployment.md#dep-021-eight-runtime-images-from-one-dockerfile) | `DEP-01.11` | `a2ca3af` | `ba06669` |
| [DEP-01.8](deploy/01-container-deployment.md#dep-018-who-mounts-which-volume-and-which-socket) | [DEP-02.3](deploy/02-step3b2-deployment.md#dep-023-who-mounts-which-volume-and-which-bind) |  | `7b9c652` | `aff3114` |
| [DEP-01.9](deploy/01-container-deployment.md#dep-019-networks-and-which-services-have-none) | [DEP-02.4](deploy/02-step3b2-deployment.md#dep-024-networks-and-which-services-have-none) |  | `7b9c652` | `aff3114` |
| [DEP-01.11](deploy/01-container-deployment.md#dep-0111-four-runtime-images-from-one-dockerfile) | [DEP-02.1](deploy/02-step3b2-deployment.md#dep-021-eight-runtime-images-from-one-dockerfile) |  | `7b9c652` | `aff3114` |
| [FLOW-01.1](flows/01-bootstrap-claim.md#flow-011-the-claim-in-one-picture) | [FLOW-01.9](flows/01-bootstrap-claim.md#flow-019-the-claim-in-one-picture-with-the-signer-behind-it) |  | `ba06669` | `d93cefc` |
| [FLOW-01.6](flows/01-bootstrap-claim.md#flow-016-the-store-transaction-and-what-each-refusal-becomes) | [FLOW-01.10](flows/01-bootstrap-claim.md#flow-0110-the-store-transaction-and-what-each-refusal-becomes-as-shipped) |  | `ba06669` | `d93cefc` |
| [FLOW-01.7](flows/01-bootstrap-claim.md#flow-017-after-the-commit-token-file-activation-projection) | [FLOW-01.11](flows/01-bootstrap-claim.md#flow-0111-after-the-commit-token-file-activation-projection-as-shipped) |  | `ba06669` | `d93cefc` |
| [FLOW-02.2](flows/02-backup-restore.md#flow-022-building-the-directory) | [FLOW-02.10](flows/02-backup-restore.md#flow-0210-building-the-directory-backup-format-3) |  | `a2ca3af` | `ba06669` |
| [FLOW-02.8](flows/02-backup-restore.md#flow-028-start-up-clean-up-of-interrupted-backups) | [FLOW-02.9](flows/02-backup-restore.md#flow-029-start-up-clean-up-of-interrupted-backups) |  | `ba06669` | `d93cefc` |
| [FLOW-03.6](flows/03-step2-system.md#flow-036-the-pod-archive-inside-the-backup) | [FLOW-03.12](flows/03-step2-system.md#flow-0312-the-pod-archive-inside-a-format-3-backup) |  | `a2ca3af` | `ba06669` |
| [FLOW-03.10](flows/03-step2-system.md#flow-0310-the-deployment-the-contract-specifies) | [FLOW-03.11](flows/03-step2-system.md#flow-0311-the-deployment-as-shipped) |  | `ac0750d` | `9137098` |
| [FLOW-04.3](flows/04-member-lifecycle.md#flow-043-a-suspension-end-to-end) | [FLOW-04.10](flows/04-member-lifecycle.md#flow-0410-a-suspension-end-to-end-with-the-signer-half-retried) |  | `a2ca3af` | `ba06669` |
| [FLOW-05.1](flows/05-key-custody.md#flow-051-who-holds-what-and-who-may-call-which-socket) | [FLOW-07.1](flows/07-step3b2-system.md#flow-071-processes-sockets-and-networks-with-the-proxy-and-the-runner) |  | `7b9c652` | `aff3114` |
| [FLOW-05.3](flows/05-key-custody.md#flow-053-desired-state-key-revisions-and-the-signers-confirmation) | [FLOW-05.10](flows/05-key-custody.md#flow-0510-desired-state-key-revisions-and-the-confirmation-retried-until-settled) |  | `a2ca3af` | `ba06669` |
| [FLOW-05.5](flows/05-key-custody.md#flow-055-signing-windows-across-a-signer-restart) | [FLOW-05.11](flows/05-key-custody.md#flow-0511-signing-windows-across-a-signer-restart-tied-to-the-signers-boot) |  | `a2ca3af` | `ba06669` |
| [FLOW-05.7](flows/05-key-custody.md#flow-057-restore-every-key-comes-back-disabled) | [FLOW-07.9](flows/07-step3b2-system.md#flow-079-after-a-restore-every-key-back-disabled) | `FLOW-05.12` | `a2ca3af` | `ba06669` |
| [FLOW-05.12](flows/05-key-custody.md#flow-0512-restore-both-identities-every-key-back-disabled-under-the-restores-operation) | [FLOW-07.9](flows/07-step3b2-system.md#flow-079-after-a-restore-every-key-back-disabled) |  | `7b9c652` | `aff3114` |
| [FLOW-06.1](flows/06-step3-system.md#flow-061-processes-networks-and-published-ports) | [FLOW-07.1](flows/07-step3b2-system.md#flow-071-processes-sockets-and-networks-with-the-proxy-and-the-runner) | `FLOW-06.10` | `a2ca3af` | `ba06669` |
| [FLOW-06.2](flows/06-step3-system.md#flow-062-volumes-and-sockets) | [FLOW-07.1](flows/07-step3b2-system.md#flow-071-processes-sockets-and-networks-with-the-proxy-and-the-runner) |  | `7b9c652` | `aff3114` |
| [FLOW-06.8](flows/06-step3-system.md#flow-068-one-lifecycle-change-across-the-processes) | [NODE-09.10](node/09-work-engine.md#node-0910-what-enforced-is-made-of) |  | `7b9c652` | `aff3114` |
| [FLOW-06.9](flows/06-step3-system.md#flow-069-how-an-application-key-comes-to-exist-in-3b-1) | [FLOW-07.3](flows/07-step3b2-system.md#flow-073-a-member-installs-and-consents) |  | `7b9c652` | `aff3114` |
| [FLOW-06.10](flows/06-step3-system.md#flow-0610-processes-networks-and-published-ports-with-the-proxy-listener-on-its-own-network) | [FLOW-07.1](flows/07-step3b2-system.md#flow-071-processes-sockets-and-networks-with-the-proxy-and-the-runner) |  | `7b9c652` | `aff3114` |
| [NODE-01.1](node/01-store.md#node-011-what-the-file-holds) | [NODE-01.21](node/01-store.md#node-0121-the-step-3b-tables-and-the-operations-that-now-write-them) | `NODE-01.9` | `9137098` | `d93cefc` |
| [NODE-01.2](node/01-store.md#node-012-the-fixed-order-inside-one-claim-transaction) | [NODE-01.10](node/01-store.md#node-0110-the-fixed-order-inside-one-claim-transaction) |  | `9137098` | `d93cefc` |
| [NODE-01.9](node/01-store.md#node-019-what-the-file-holds) | [NODE-01.21](node/01-store.md#node-0121-the-step-3b-tables-and-the-operations-that-now-write-them) | `NODE-01.13` | `ba06669` | `ac0750d` |
| [NODE-01.12](node/01-store.md#node-0112-the-member-transitions-the-store-allows) | [NODE-01.14](node/01-store.md#node-0114-the-member-states-and-their-transitions) |  | `ba06669` | `ac0750d` |
| [NODE-01.13](node/01-store.md#node-0113-what-the-file-holds-at-schema-4) | [NODE-01.21](node/01-store.md#node-0121-the-step-3b-tables-and-the-operations-that-now-write-them) |  | `7b9c652` | `aff3114` |
| [NODE-01.15](node/01-store.md#node-0115-one-member-operation-as-a-transaction) | [NODE-01.21](node/01-store.md#node-0121-the-step-3b-tables-and-the-operations-that-now-write-them) |  | `7b9c652` | `aff3114` |
| [NODE-02.3](node/02-signer.md#node-023-three-ways-in-chosen-by-what-the-node-has-recorded) | [NODE-02.7](node/02-signer.md#node-027-opening-keystore-version-2-for-serving) |  | `ba06669` | `d93cefc` |
| [NODE-02.6](node/02-signer.md#node-026-what-a-crash-during-key-creation-leaves-behind) | [NODE-02.8](node/02-signer.md#node-028-what-a-crash-leaves-behind-version-1-and-version-2) |  | `ba06669` | `d93cefc` |
| [NODE-02.9](node/02-signer.md#node-029-the-process-and-its-two-sockets) | [FLOW-07.1](flows/07-step3b2-system.md#flow-071-processes-sockets-and-networks-with-the-proxy-and-the-runner) |  | `7b9c652` | `aff3114` |
| [NODE-02.11](node/02-signer.md#node-0211-an-application-keys-state-ordered-by-revision) | [NODE-02.15](node/02-signer.md#node-0215-an-application-keys-state-ordered-by-revision-with-destroyed-revisions-remembered) |  | `a2ca3af` | `ba06669` |
| [NODE-02.13](node/02-signer.md#node-0213-the-keystore-export-and-its-import-for-a-restore) | [NODE-02.16](node/02-signer.md#node-0216-the-keystore-export-the-recipients-the-manifest-records-and-the-import-for-a-restore) |  | `a2ca3af` | `ba06669` |
| [NODE-03.1](node/03-controller.md#node-031-boot-order-of-stratumd-serve) | [NODE-03.14](node/03-controller.md#node-0314-boot-order-of-stratumd-serve-with-the-signer) |  | `ba06669` | `ac0750d` |
| [NODE-03.5](node/03-controller.md#node-035-how-an-applied-revision-becomes-active) | [NODE-03.12](node/03-controller.md#node-0312-how-an-applied-revision-becomes-active) |  | `9137098` | `d93cefc` |
| [NODE-03.8](node/03-controller.md#node-038-what-the-server-holds-in-memory) | [NODE-03.13](node/03-controller.md#node-0313-what-the-server-holds-in-memory) |  | `9137098` | `d93cefc` |
| [NODE-03.21](node/03-controller.md#node-0321-the-signer-bridge-and-key-reconcile) | [FLOW-07.3](flows/07-step3b2-system.md#flow-073-a-member-installs-and-consents) | `NODE-03.23` | `a2ca3af` | `ba06669` |
| [NODE-03.23](node/03-controller.md#node-0323-the-signer-bridge-key-reconcile-and-the-key-sync-worker) | [FLOW-07.3](flows/07-step3b2-system.md#flow-073-a-member-installs-and-consents) |  | `7b9c652` | `aff3114` |
| [NODE-04.1](node/04-gate.md#node-041-the-order-a-pod-request-is-decided-in) | [NODE-04.11](node/04-gate.md#node-0411-the-order-a-pod-request-is-decided-in) |  | `ac0750d` | `9137098` |
| [NODE-04.4](node/04-gate.md#node-044-the-directory-long-poll) | [NODE-04.12](node/04-gate.md#node-0412-the-directory-long-poll) |  | `ba06669` | `ac0750d` |
| [NODE-04.14](node/04-gate.md#node-0414-application-keys-and-the-proxy-listener) | [NODE-04.18](node/04-gate.md#node-0418-the-tenant-routes-forwarded-and-both-listeners-by-name) | `NODE-04.17` | `a2ca3af` | `ba06669` |
| [NODE-04.17](node/04-gate.md#node-0417-application-keys-the-proxy-listener-and-the-tenant-routes) | [NODE-04.18](node/04-gate.md#node-0418-the-tenant-routes-forwarded-and-both-listeners-by-name) |  | `7b9c652` | `aff3114` |
| [NODE-07.4](node/07-pod-proxy.md#node-074-the-order-a-jobs-pod-request-is-decided-in) | [NODE-07.9](node/07-pod-proxy.md#node-079-the-order-a-jobs-pod-request-is-decided-in) |  | `910c2fa` | `7b9c652` |
| [NODE-07.5](node/07-pod-proxy.md#node-075-signing-and-forwarding-and-what-comes-back) | [NODE-07.10](node/07-pod-proxy.md#node-0710-signing-and-forwarding-and-what-comes-back) |  | `910c2fa` | `7b9c652` |
| [NODE-07.7](node/07-pod-proxy.md#node-077-limits-per-lease-and-for-the-whole-proxy) | [NODE-07.11](node/07-pod-proxy.md#node-0711-limits-per-lease-and-for-the-whole-proxy) |  | `910c2fa` | `7b9c652` |
| [PUB-01.17](published/01-node-core.md#pub-0117-the-error-codes-the-steps-add-and-who-sends-them) | [PUB-01.18](published/01-node-core.md#pub-0118-the-error-codes-steps-3a-and-3b-add-and-who-sends-them) |  | `7b9c652` | `aff3114` |
| [PUB-02.2](published/02-node-config.md#pub-022-schema-version-1-grouped-by-apply-class) | [PUB-02.8](published/02-node-config.md#pub-028-schema-version-1-at-step-3a-by-section) |  | `ba06669` | `d93cefc` |
| [PUB-03.2](published/03-node-cli.md#pub-032-commands-and-how-each-ends) | [PUB-03.10](published/03-node-cli.md#pub-0310-commands-and-how-each-ends) |  | `9137098` | `d93cefc` |
| [PUB-03.18](published/03-node-cli.md#pub-0318-server-codes-added-in-step-3a-exit-status-hint-and-what-the-gate-sends) | [PUB-03.20](published/03-node-cli.md#pub-0320-the-application-commands-and-exit-codes-39-to-44) | `PUB-03.19` | `a2ca3af` | `ba06669` |
| [PUB-03.19](published/03-node-cli.md#pub-0319-server-codes-added-in-step-3a-and-3b-1-exit-status-hint-and-what-the-gate-sends) | [PUB-03.20](published/03-node-cli.md#pub-0320-the-application-commands-and-exit-codes-39-to-44) |  | `7b9c652` | `aff3114` |
<!-- END GENERATED DIAGRAM INDEX -->
