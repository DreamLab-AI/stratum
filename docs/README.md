# Stratum documentation

Pages are grouped here by what the reader is trying to do. Dated records and reviews are kept as written, so some of them describe earlier versions.

## A member using a node

- [The web front page](guides/web-surface.md): upload, download and manage applications from a browser.
- [Vault sync](guides/vault-sync.md): mirror an Obsidian folder into your own pod.
- [Pod applications](guides/pod-applications.md): install a supervised tool once and call it from the CLI or an MCP client.
- [Scheduled jobs](guides/scheduled-jobs.md): run an application on a calendar.
- [Project extensions](guides/extension-examples.md): what a project can supply, with examples.
- [Memory grants](guides/memory-grants.md): let one principal on a trusted peer node read chosen namespaces.
- [Team memory](guides/team-memory.md): a shared, jointly edited project notebook.
- [Signed RVF exports](guides/rvf-exports.md): pack records into a signed store and verify it offline.
- [Capabilities in full](capabilities.md): the complete list of what a node offers.

## An operator running a node

- [Quick start](guides/quick-start.md): set up a node, run the report app, claim it and invite a first member.
- [Guided setup](guides/guided-setup.md): let a model propose configuration changes for you to check.
- [Workspace defaults](guides/workspace-defaults.md): the tools and instructions every interactive workspace ships with.
- [Project mounts](guides/project-mounts.md): bind host project directories into a workspace.
- [Multi-repo workspaces](guides/multi-repo-workspaces.md): several git repositories as one workspace with `meta`.
- [Audit checkpoints](guides/audit-checkpoints.md): notice an audit log that was cut short or rewritten.
- [Host status ledger](status.md): how far each part has run on a real host, release by release.
- [Kanban agent responder](guides/agent-responder.md): simulation only; what a live trial would need ([decision D33](design/agent-responder.md), [crate page](crates/stratum-responder.md)).
- [Deployment and recovery](../deploy/README.md): the host deployment guide.

## A developer changing the code

- [Crate pages](crates/): one page per crate.
- [Diagrams](diagrams/): 48 topics of Mermaid diagrams, each claim cited to a file and line at a stamped commit.
- [Decision register](design/ADR.md): the architecture decisions (D-numbers) and their status.
- [Domain model](design/DDD.md): the architecture entry point.
- [Product requirements](design/PRD.md), [deployment scope](design/scope.md) and [roadmap](design/roadmap.md).
- [Extensions](design/extensions.md): the contract for independently installed packages.
- [Agentbox retirement](design/agentbox-retirement.md): decisions D22 and D23 and the plan written on 16 December 2026 for retiring the earlier fleet. Agentbox is retired; the outcome of its cutover checks is not recorded here.
- [Host services for a member](design/host-reconciler.md): a draft decision for one host command per member.
- [Changing a node's administrator](design/administrator-change.md): a proposed decision, not agreed and not built.
- [A departed member's host services](design/member-retirement.md): a draft decision for retiring them after a purge.
- [D34, a browser for each member](design/member-browser.md): a draft proposal for one runner-owned browser container per member.
- [Agent runtime](design/agent-runtime.md): tenants, agents, harnesses and model providers.
- [Knowledge and history](design/knowledge-and-history.md): DID ownership, pod history and the governed graph.
- [Design archive](design/archive/): superseded notes, kept for history.
- [Contributing](../CONTRIBUTING.md): build, test and where decisions live.

## A reviewer checking claims

- [Expectations](expectations/): the acceptance contracts each step was built and checked against, with their design and code reviews beside them.
- [Reviews](reviews/): external and cross-vendor reviews, triage notes and review run output.
- [Evidence](evidence/): dated records of host runs and builds, kept as written.
- [Diagram register](diagrams/REGISTER.md): every place the diagrams found the code and the records disagreeing, with the debts, open questions and invariants beside them.
- [Security reports](../SECURITY.md): how to report a vulnerability.
