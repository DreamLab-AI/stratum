---
name: vanity-engineering-review
description: Review a change, system or proposal for avoidable complexity and test whether a simpler alternative preserves the required behaviour.
---

# Review engineering complexity

Identify the requirement, acceptance test, users and operational constraints first. Check production callers, deployed configuration, documentation, ownership and incident history. Mark missing evidence as unknown. Avoid attributing motives. A security boundary, recovery path or compatibility contract can justify code that is rarely exercised.

## Inspect the design

Use the [pattern catalogue](references/detection-patterns.md) to generate hypotheses. For each candidate, answer these questions.

- What observable guarantee would disappear if the code were removed? Include existing stored data, offline clients and future rollback.
- Would a supported dependency or a direct call meet the same requirement? Compare build size, runtime cost, support burden, migration cost and failure isolation.
- How many components must a new contributor understand to make one routine change? Trace a concrete edit.
- Which observed scale or workload requires this complexity? Use measured data where it exists.
- Which assumptions could a deployment owner disprove? Look for a second consumer or independent release boundary before suggesting consolidation.

For Stratum, distinguish a workspace command, finite job, per-member application and shared broker. Compare the simplest alternatives under the same grants, egress rules and data boundaries. A single plugin can still justify its interface if the interface keeps a provider key outside a member’s process.

## Report findings

Give at most seven prioritised findings. Cite a source location, requirement ID, evidence for and against, simpler option, migration risk and a discriminating test. V0 is cosmetic, V1 recurring maintenance friction, V2 a structural cost and V3 amplification across consumers. State observed maintenance time separately from estimated savings. If using a complexity ratio, disclose the units and counts and compare only like-for-like tasks. An unsupported score adds no evidence.

For uncertain investments use the [continuation review](references/continuation.md). Return recommendations to the owner. This review grants no authority to delete a system, withdraw access or retire a deployment. Verify any accepted change with the project's own tests and review process.
