---
name: bhil-methodology
description: Plan a feature or sprint, trace tasks and architectural decisions back to product requirements, and check the document links before review.
---

# Trace a change from requirement to release

Start with the project's existing decisions, issue IDs and naming conventions. Use this workflow for a maintained chain of product requirements (PRD), specifications (SPEC), architecture decisions (ADR), tasks and release evidence. Use prd2build to extract the initial design from source material, and the project's own implementation and test workflow for the evidence. For a small repair, a regression and its control may suffice.

## Start or adopt a plan

Work in the writable project. Use `stratum-plan --root DIR` before the subcommand to choose a dedicated planning tree. The default is docs/planning. For an existing tree inspect it and run `check` first. Initialisation creates a new directory and leaves the harness, Git configuration and other documentation alone.

```sh
stratum-plan init 'Search' --stack Rust --description 'Search local project notes'
stratum-plan new sprint 'Offline search'
stratum-plan new prd 'Find a note' --sprint S-01
stratum-plan new spec 'Local index' --parent PRD-001 --sprint S-01
stratum-plan new adr 'Store the index per member' --parent SPEC-001
stratum-plan new task 'Verify member isolation' --parent SPEC-001 --sprint S-01
stratum-plan check
```

The example assumes a new tree. Use the printed IDs in a populated one. Generation adds one draft at a time. It never edits a parent. Update PRD children, SPEC tasks and SPEC adrs as YAML lists, such as `tasks: [TASK-001]`. Use `depends_on: [TASK-002]` for prerequisite tasks. Add the sprint dates and replace sample values and example technologies. Remove the draft marker only after reviewing the whole document. Keep accepted decisions immutable by using a superseding record.

## Review the chain

1. Write observable requirements and exclusions. For example, when a member searches, the index shall return only that member’s notes. Include a negative example with two members.
2. In the specification, state the interface, ownership, error behaviour and acceptance criteria. Map each criterion to an experiment or test. Describe any probabilistic criteria separately.
3. In each ADR compare alternatives, migration cost, rollback and a trigger to revisit the decision. Use `new model-selection` with `--review-trigger`, `new prompt-strategy` or `new agent-orchestration` when appropriate. Use `new guardrails` with a SPEC parent for safety requirements.
4. Split work into tasks with explicit prerequisites. Run `stratum-plan check --strict` before promotion. Review the emitted dependency order. A structural pass cannot establish approval, usefulness or working software.
5. Link each task to a tested revision, [review](templates/PULL_REQUEST_TEMPLATE.md) and deployment evidence. Record outstanding failures and the next reproducible check in progress/. At sprint close compare planned work with actual outcomes and update the next requirements.

## Evaluations and handover

The [prompt registry](templates/PROMPT-REGISTRY.md) and [evaluation example](templates/EVAL-SUITE-TEMPLATE.yaml) are project inputs. Adapt the paths, provider, test cases and thresholds first. No model call is required for document checks. Use only authorised providers and member-approved data. For a later session use the project records and the approved stratum-memory interface if available. Keep raw project evidence separate from durable shared knowledge.

Adapted from the *BHIL AI-First Development Toolkit by Barry Hurd (barryhurd.com)*, MIT; see [LICENSE](LICENSE).
