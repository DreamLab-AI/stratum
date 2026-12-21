# Stratum diagrams

A set of Mermaid diagrams for the Stratum repository, grouped into topic files. Each topic explains one subsystem twice, once for people who work on the code and once for people who run or own the node. Every diagram cites the code it describes as `path:line`, and every topic is stamped with the commit it was read at. `node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams --check --cite-check` checks the structure and the citations.

The corpus describes what the repository does at the stamped commit. It does not propose changes. Where the code and the design records disagree, the topic says so in a marked line, and those lines are collected in [REGISTER.md](REGISTER.md).

## Start here

### If you will change the code

1. [estate/](estate/) first: how the workspace is composed, how one request travels from a member's key to a pod, and where each trust boundary sits.
2. The area that owns the crate you will touch. The area list below says which crates each one covers, and [COVERAGE.md](COVERAGE.md) maps every source file to its topics.
3. The test and gate topic in `estate/` before you open a pull request: it lists what CI runs and what a host run adds.

### If you run or own a node

1. The deployment topologies and trust-boundary topics in [estate/](estate/): what runs where, and what the operator can and cannot see.
2. [operations/](operations/): installing, claiming, backing up, restoring and upgrading a node.
3. The `For the business` section of any topic: the same material in the product's own words, without code names.

### If you want the open problems

1. [REGISTER.md](REGISTER.md) lists every tension, debt, drift, open question and invariant, each linked to its topic.
2. [COVERAGE.md](COVERAGE.md) shows which decisions (D01 onwards), governing documents and source files each topic evidences.
3. [DECISIONS-TIMELINE.md](DECISIONS-TIMELINE.md) puts the decisions and their reversals in date order.

## Areas, in reading order

| Area | Prefix | What it covers |
|---|---|---|
| [estate/](estate/) | ES | Cross-cutting: repository composition, one request end to end, trust boundaries, deployment topologies, the test and gate system, the design records |
| [node/](node/) | ND | The controller, its store, identity and configuration: how a node decides and remembers |
| [gate/](gate/) | GT | The only remote listener, the pod server behind it and the browser front page |
| [work/](work/) | WK | Applications as sealed jobs: installation, scheduling, leases, the runner, the pod proxy, egress and secrets |
| [workspace/](workspace/) | WS | Member coding workspaces: profile projection, sessions, skills, the MCP hub, memory, the model gateway and the decline floor |
| [federation/](federation/) | FD | Node-to-node messaging, shared memory answers and federated telemetry |
| [operations/](operations/) | OP | The `stratum` client and operator interface, the guided deployment, images, Compose projects, host scripts and the RVF sidecar |

## Diagram index

<!-- BEGIN GENERATED DIAGRAM INDEX -->
_49 topic files, 285 diagrams. Regenerate with_ `node docs/diagrams/tools/diagram-index-gen.cjs docs/diagrams`.

### estate

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| ES-01 | [Repository composition](estate/01-repository-composition.md) | 6 | flowchart | [README.md](../../README.md), [ADR.md](../../docs/design/ADR.md), [extensions.md](../../docs/design/extensions.md) | D01, D20, D21 |
| ES-02 | [One request end to end](estate/02-one-request-end-to-end.md) | 6 | sequenceDiagram, flowchart | [ADR.md](../../docs/design/ADR.md), [DDD.md](../../docs/design/DDD.md) | D03, D04, D10 |
| ES-03 | [Trust boundaries](estate/03-trust-boundaries.md) | 6 | flowchart | [ADR.md](../../docs/design/ADR.md), [SECURITY.md](../../SECURITY.md) | D04, D09, D12, D14 |
| ES-04 | [Deployment topologies](estate/04-deployment-topologies.md) | 6 | flowchart | [scope.md](../../docs/design/scope.md), [PRD.md](../../docs/design/PRD.md), [README.md](../../deploy/README.md), [ADR.md](../../docs/design/ADR.md) | D01, D05, D07, D08 |
| ES-05 | [Test and gate system](estate/05-test-and-gate-system.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-3b.md](../../docs/expectations/step-3b.md), [PRD.md](../../docs/design/PRD.md), [ADR.md](../../docs/design/ADR.md) | D06, D08 |
| ES-06 | [The design-record system](estate/06-the-design-record-system.md) | 6 | flowchart, stateDiagram-v2 | [PRD.md](../../docs/design/PRD.md), [ADR.md](../../docs/design/ADR.md), [DDD.md](../../docs/design/DDD.md), [roadmap.md](../../docs/design/roadmap.md), [agentbox-retirement.md](../../docs/design/agentbox-retirement.md), [diagram-review.md](../../docs/design/archive/diagram-review.md) | D13, D22, D23 |
| ES-07 | [Keys and cryptography inventory](estate/07-keys-and-cryptography-inventory.md) | 6 | flowchart, stateDiagram-v2, sequenceDiagram | [ADR.md](../../docs/design/ADR.md) | D10, D14 |

### node

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| ND-01 | [The controller, composition and boot](node/01-controller-composition-and-boot.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [stratum-controller.md](../../docs/crates/stratum-controller.md), [DDD.md](../../docs/design/DDD.md), [ADR.md](../../docs/design/ADR.md) | D01, D06 |
| ND-02 | [Identity and signed requests](node/02-identity-and-signed-requests.md) | 6 | classDiagram, sequenceDiagram, flowchart | [stratum-node-core.md](../../docs/crates/stratum-node-core.md), [ADR.md](../../docs/design/ADR.md) | D10, D14 |
| ND-03 | [Node configuration](node/03-node-configuration.md) | 6 | classDiagram, flowchart, sequenceDiagram | [stratum-node-config.md](../../docs/crates/stratum-node-config.md), [ADR.md](../../docs/design/ADR.md) | D02 |
| ND-04 | [Durable state](node/04-durable-state.md) | 7 | erDiagram, sequenceDiagram, flowchart, stateDiagram-v2 | [stratum-store.md](../../docs/crates/stratum-store.md), [DDD.md](../../docs/design/DDD.md), [ADR.md](../../docs/design/ADR.md) | D06 |
| ND-05 | [Membership, admission and pod provisioning](node/05-membership-admission-and-pod-provisioning.md) | 7 | stateDiagram-v2, sequenceDiagram, flowchart | [ADR.md](../../docs/design/ADR.md), [PRD.md](../../docs/design/PRD.md) | D03, D04, D06, D12 |
| ND-06 | [Key custody, the signer](node/06-key-custody-the-signer.md) | 6 | flowchart, stateDiagram-v2, sequenceDiagram | [stratum-signer.md](../../docs/crates/stratum-signer.md), [ADR.md](../../docs/design/ADR.md) | D04, D12, D14 |
| ND-07 | [Backup, restore, purge and archive](node/07-backup-restore-purge-and-archive.md) | 6 | sequenceDiagram, flowchart, stateDiagram-v2 | [ADR.md](../../docs/design/ADR.md), [PRD.md](../../docs/design/PRD.md) | D08, D14 |
| ND-08 | [The controller's HTTP surface](node/08-controller-http-surface.md) | 5 | flowchart, sequenceDiagram | [DDD.md](../../docs/design/DDD.md), [stratum-controller.md](../../docs/crates/stratum-controller.md), [ADR.md](../../docs/design/ADR.md) | D03, D06, D08, D28 |

### gate

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| GT-01 | [The gate's request pipeline](gate/01-request-pipeline.md) | 6 | flowchart, sequenceDiagram | [stratum-gate.md](../../docs/crates/stratum-gate.md), [ADR.md](../../docs/design/ADR.md) | D03, D04, D28 |
| GT-02 | [Replay, rate limits, budgets and streaming](gate/02-replay-rate-budgets-streaming.md) | 5 | stateDiagram-v2, flowchart, sequenceDiagram | [ADR.md](../../docs/design/ADR.md), [stratum-gate.md](../../docs/crates/stratum-gate.md) | D13, D28 |
| GT-03 | [The pod server and its launcher](gate/03-pod-server-launcher.md) | 5 | sequenceDiagram, flowchart | [ADR.md](../../docs/design/ADR.md), [pod-applications.md](../../docs/guides/pod-applications.md) | D04 |
| GT-04 | [The web page logic](gate/04-web-page-logic.md) | 7 | flowchart, sequenceDiagram, stateDiagram-v2 | [web-surface.md](../../docs/guides/web-surface.md), [web-surface.md](../../docs/expectations/web-surface.md) | D03, D10 |
| GT-05 | [The browser view and its build](gate/05-browser-view-and-build.md) | 5 | flowchart, sequenceDiagram | [web-surface.md](../../docs/guides/web-surface.md) | D03 |

### work

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| WK-01 | [Applications, installations and grants](work/01-applications-installations-grants.md) | 6 | classDiagram, sequenceDiagram, stateDiagram-v2, flowchart | [pod-applications.md](../../docs/guides/pod-applications.md), [extensions.md](../../docs/design/extensions.md), [ADR.md](../../docs/design/ADR.md) | D05, D20 |
| WK-02 | [Schedules, jobs and leases](work/02-schedules-jobs-and-leases.md) | 7 | flowchart, stateDiagram-v2, sequenceDiagram | [scheduled-jobs.md](../../docs/guides/scheduled-jobs.md), [step-4f.md](../../docs/expectations/step-4f.md), [step-3b.md](../../docs/expectations/step-3b.md), [ADR.md](../../docs/design/ADR.md) | D05, D06 |
| WK-03 | [The runner](work/03-the-runner.md) | 7 | flowchart, sequenceDiagram, stateDiagram-v2 | [stratum-runner.md](../../docs/crates/stratum-runner.md), [step-3b.md](../../docs/expectations/step-3b.md), [README.md](../../deploy/README.md), [ADR.md](../../docs/design/ADR.md) | D05, D06 |
| WK-04 | [Slots, wipe and workspace containers](work/04-slots-wipe-and-workspace-containers.md) | 7 | stateDiagram-v2, flowchart, sequenceDiagram | [step-3b.md](../../docs/expectations/step-3b.md), [step-4b-profile.md](../../docs/expectations/step-4b-profile.md), [ADR.md](../../docs/design/ADR.md) | D06, D09 |
| WK-05 | [Internal wire contracts](work/05-internal-wire-contracts.md) | 6 | flowchart, classDiagram, sequenceDiagram | [stratum-work-wire.md](../../docs/crates/stratum-work-wire.md) | D05 |
| WK-06 | [The pod proxy and the job SDK](work/06-pod-proxy-and-job-sdk.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [stratum-pod-proxy.md](../../docs/crates/stratum-pod-proxy.md), [stratum-node-sdk.md](../../docs/crates/stratum-node-sdk.md) | D04, D05 |
| WK-07 | [Egress and secrets for applications](work/07-egress-and-secrets.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [ADR.md](../../docs/design/ADR.md), [step-4f.md](../../docs/expectations/step-4f.md) | D05, D09, D12 |
| WK-08 | [The report application and probe](work/08-report-application-and-probe.md) | 5 | sequenceDiagram, stateDiagram-v2, classDiagram, flowchart | [pod-applications.md](../../docs/guides/pod-applications.md), [scheduled-jobs.md](../../docs/guides/scheduled-jobs.md) | D05 |

### workspace

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| WS-01 | [Workspace anatomy and the profile](workspace/01-workspace-anatomy-and-profile.md) | 5 | flowchart, sequenceDiagram, stateDiagram-v2 | [agent-runtime.md](../../docs/design/agent-runtime.md), [workspace-defaults.md](../../docs/guides/workspace-defaults.md), [step-4b-profile.md](../../docs/expectations/step-4b-profile.md), [ADR.md](../../docs/design/ADR.md) | D09, D15, D28 |
| WS-02 | [The projector](workspace/02-the-projector.md) | 5 | sequenceDiagram, flowchart | [step-4b-profile.md](../../docs/expectations/step-4b-profile.md), [ADR.md](../../docs/design/ADR.md) | D15 |
| WS-03 | [The session plane](workspace/03-the-session-plane.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [step-4b-sessions.md](../../docs/expectations/step-4b-sessions.md), [agent-runtime.md](../../docs/design/agent-runtime.md), [ADR.md](../../docs/design/ADR.md) | D09, D30 |
| WS-04 | [The skill store](workspace/04-the-skill-store.md) | 5 | flowchart, sequenceDiagram, stateDiagram-v2 | [extensions.md](../../docs/design/extensions.md), [extension-examples.md](../../docs/guides/extension-examples.md), [capabilities.md](../../docs/capabilities.md), [step-4b-profile.md](../../docs/expectations/step-4b-profile.md), [skill-modules.md](../../docs/design/skill-modules.md) | D15, D20, D29 |
| WS-05 | [The MCP hub](workspace/05-the-mcp-hub.md) | 5 | flowchart, sequenceDiagram, stateDiagram-v2 | [ADR.md](../../docs/design/ADR.md), [step-4b-profile.md](../../docs/expectations/step-4b-profile.md) | D15 |
| WS-06 | [Memory](workspace/06-memory.md) | 6 | flowchart, sequenceDiagram | [agent-runtime.md](../../docs/design/agent-runtime.md), [memory-grants.md](../../docs/guides/memory-grants.md), [team-memory.md](../../docs/guides/team-memory.md), [ADR.md](../../docs/design/ADR.md) | D16 |
| WS-07 | [The model gateway](workspace/07-the-model-gateway.md) | 7 | flowchart, sequenceDiagram, stateDiagram-v2 | [agent-runtime.md](../../docs/design/agent-runtime.md), [ADR.md](../../docs/design/ADR.md), [gateway-tools.md](../../docs/design/gateway-tools.md) | D13, D27 |
| WS-08 | [The floor and the decline recorder](workspace/08-the-floor-and-the-decline-recorder.md) | 5 | sequenceDiagram, flowchart, stateDiagram-v2 | [step-4b-profile.md](../../docs/expectations/step-4b-profile.md), [ADR.md](../../docs/design/ADR.md) | D13 |
| WS-09 | [Host project directories](workspace/09-host-project-directories.md) | 6 | flowchart, sequenceDiagram | [project-mounts.md](../../docs/guides/project-mounts.md), [multi-repo-workspaces.md](../../docs/guides/multi-repo-workspaces.md), [project-mounts.md](../../docs/expectations/project-mounts.md), [ADR.md](../../docs/design/ADR.md) | D17 |
| WS-10 | [The recall hook](workspace/10-the-recall-hook.md) | 5 | flowchart, sequenceDiagram | [stratum-recall.md](../../docs/crates/stratum-recall.md), [single-owner-memory-pool.md](../../docs/design/single-owner-memory-pool.md), [ADR.md](../../docs/design/ADR.md) | D15, D16 |

### federation

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| FD-01 | [Relay transport and TLS](federation/01-relay-transport-and-tls.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [ADR.md](../../docs/design/ADR.md), [step-4e.md](../../docs/expectations/step-4e.md) | D07, D14 |
| FD-02 | [Federation in the node](federation/02-federation-in-the-node.md) | 6 | stateDiagram-v2, sequenceDiagram, flowchart | [ADR.md](../../docs/design/ADR.md), [PRD.md](../../docs/design/PRD.md), [step-4e.md](../../docs/expectations/step-4e.md) | D07 |
| FD-03 | [Shared memory across nodes](federation/03-shared-memory-across-nodes.md) | 5 | sequenceDiagram, classDiagram, flowchart | [team-memory.md](../../docs/guides/team-memory.md), [memory-grants.md](../../docs/guides/memory-grants.md), [agent-runtime.md](../../docs/design/agent-runtime.md) | D07, D16 |
| FD-04 | [Federated telemetry](federation/04-federated-telemetry.md) | 5 | stateDiagram-v2, sequenceDiagram, flowchart | [agent-runtime.md](../../docs/design/agent-runtime.md) | D07 |

### operations

| ID | Topic | Diagrams | Kinds | Governing | ADRs |
|----|-------|----------|-------|-----------|------|
| OP-01 | [The stratum client](operations/01-the-stratum-client.md) | 6 | flowchart, sequenceDiagram | [stratum-node-cli.md](../../docs/crates/stratum-node-cli.md), [quick-start.md](../../docs/guides/quick-start.md), [PRD.md](../../docs/design/PRD.md) | D02, D03, D08 |
| OP-02 | [The operator TUI](operations/02-the-operator-tui.md) | 5 | flowchart, sequenceDiagram, stateDiagram-v2 | [README.md](../../README.md), [guided-setup.md](../../docs/guides/guided-setup.md) | D08 |
| OP-03 | [Vault sync](operations/03-vault-sync.md) | 5 | sequenceDiagram, flowchart, classDiagram, stateDiagram-v2 | [vault-sync.md](../../docs/guides/vault-sync.md) | D11 |
| OP-04 | [Guided deployment](operations/04-guided-deployment.md) | 6 | flowchart, sequenceDiagram, stateDiagram-v2 | [guided-deployment.md](../../docs/expectations/guided-deployment.md), [guided-setup.md](../../docs/guides/guided-setup.md), [stratum-deploy.md](../../docs/crates/stratum-deploy.md), [ADR.md](../../docs/design/ADR.md) | D08 |
| OP-05 | [Images and the node project](operations/05-images-and-the-node-project.md) | 6 | flowchart, sequenceDiagram | [README.md](../../deploy/README.md), [ADR.md](../../docs/design/ADR.md), [extensions.md](../../docs/design/extensions.md) | D01, D08, D21 |
| OP-06 | [Host scripts, instances and the GPU host](operations/06-host-scripts-instances-and-the-gpu-host.md) | 6 | flowchart, stateDiagram-v2, sequenceDiagram | [README.md](../../deploy/host/README.md), [README.md](../../deploy/gcpu/README.md), [ADR.md](../../docs/design/ADR.md) | D01, D08, D09 |
| OP-07 | [The RVF sidecar](operations/07-the-rvf-sidecar.md) | 5 | flowchart, sequenceDiagram | [rvf-exports.md](../../docs/guides/rvf-exports.md), [README.md](../../sidecars/stratum-rvf/README.md), [ADR.md](../../docs/design/ADR.md) | D05 |
<!-- END GENERATED DIAGRAM INDEX -->
