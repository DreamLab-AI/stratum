---
name: prd2build
description: Convert a product requirements document (PRD) into linked specifications, a domain model, architecture decisions, acceptance tests and an implementation plan in the member workspace.
---

# From requirements to an implementation plan

Read the supplied document or inline requirements, repository instructions, existing decision registry and affected contracts. Confirm which project owns the output. Default to docs under the writable checkout, such as /workspace/docs. Keep the original PRD intact. Use the established naming scheme and extend existing indexes. Never overwrite unrelated plans.

## Work through eight perspectives

One session can perform all eight passes. Use independent participants only when requested and available. Mark open questions instead of inventing commitments. Keep each pass focused on evidence needed by the next.

1. **Research**. Record the source revision and stable requirement IDs in docs/specification/requirements.md. Separate goals, constraints, assumptions, exclusions and measurable outcomes. Quote only what the intended readers may see.
2. **User experience**. Trace each actor through the primary journey, empty state, denial, partial failure and recovery. Include accessibility, latency and offline expectations when relevant.
3. **Current system**. Locate the owning components and existing tests. Document interfaces, error contracts, identities, persistence, compatibility and migration constraints. For a new product distinguish proposed interfaces from existing ones.
4. **Domain model**. In docs/domain describe bounded contexts, entities, aggregate invariants, events, repositories and transactions. Include schema changes, migration order and recovery where state changes. Identify which state belongs to each member.
5. **Architecture**. Record material choices in docs/adr using the project template or VisionCraft’s ADR asset. Compare feasible options against the same criteria. Link affected requirements, trust boundaries, consequences and superseded decisions. Keep proposed decisions distinct from approvals.
6. **Delivery**. Break the design into ordered milestones and vertical slices. Give each task an ID, dependency IDs, files or interfaces owned, acceptance checks and rollback. Resolve cycles before scheduling. Separate package preparation, member consent and fleet rollout.
7. **Tests**. Name a positive case and a discriminating negative case for each requirement. Include a consumer fixture for shared protocols. Specify the command, expected result and evidence location. Mark tests as planned until executed.
8. **Integration**. Write docs/implementation/INDEX.md with the dependency order, unresolved decisions and the trace table below. Link it and each section from docs/README.md. Use relative links to actual documents and stable headings.

| Requirement | Specification | Domain invariant | Decision | Task | Test | Evidence |
|---|---|---|---|---|---|---|
| R1 | Member can score a private request | Private input stays local | ADR for routing | Implement local route | Disable local provider and assert zero outbound calls | Planned |

Replace the example with project facts. Follow the links in both directions. Check for duplicate IDs, orphan requirements, tasks without coverage and broken anchors. Explicitly justify any inapplicable column. Report the changed paths, unresolved dependencies and first executable task. Use docs-alignment for an existing documentation audit. When the user also requested implementation, carry out the plan under VisionCraft and update the evidence after each verified slice. No swarm or background build is started by this skill.
