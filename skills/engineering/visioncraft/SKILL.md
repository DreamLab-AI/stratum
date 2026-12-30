---
name: visioncraft
description: Builds features with proportionate tests and evidence, diagnoses persistent bugs, and checks engineering designs and release gates. Use for expectation-driven development, difficult debugging, imported review findings, Rust changes, browser-targeted code (Rust compiled to WebAssembly by default), or a requested quality review. Simple edits and standalone prose changes do not need the full workflow.
license: "MIT OR Apache-2.0; under references/rust, the BeautifulRust material is MIT and three digests carry their sources' terms (see NOTICE, LICENSE-MIT, LICENSE-APACHE and references/rust/NOTICE.md)"
upstream: https://github.com/DreamLab-AI/visioncraft
upstream_version: "0.3.0"
---

# VisionCraft

Make the requested change, establish what the evidence supports, and leave a
result another person can inspect. Scale the method to the risk: a one-line
documentation fix needs a read-through, a small repair one regression and its
control, a shared protocol change much more.

Reading this skill starts no tools or agents, changes no project policy and
authorises no external calls. The method needs no program. The separate
`visioncraft` command is optional and this skill does not install it: where
`visioncraft --version` succeeds, use its installed help; where it does not,
nothing below depends on it. Use the repository's own tool versions and their
installed help.

## In a Stratum workspace

Where this skill is read in a Stratum workspace, read the
[Stratum note](references/stratum.md) before using optional tools or sharing
evidence. A design review works without a compiler. For hands-on work, load
the skills `rust-development`, `wasm-js` or `agentic-jujutsu` where the store
holds them.

## Choose the useful depth

| Situation | Read next |
|---|---|
| Behaviour is unclear or spans several requirements | [EDD](references/edd.md), [expectation template](assets/expectation.md) |
| A bug resists a straightforward fix | [Debugging](references/debugging.md) |
| No runtime exists in the task environment | [Static-oracle mode](references/debugging.md#static-oracle-mode) |
| Several writers, validators or routes may disagree | [Diagram diagnosis](references/diagram-diagnosis.md) |
| Rust is changing where authored diagram topics describe it, or unfamiliar Rust needs a structural read | [Sealmap sense-check and documentation](references/sealmap.md) |
| Architecture or domain boundaries need a decision | [DDD, ADR and TDD](references/methodologies.md) |
| The order of steps, retries or a half-finished run is the risk | [Written-out steps before code](references/methodologies.md#written-out-steps-before-code) |
| Specifications, prompts and delivery need lineage | [Traceability](references/traceability.md) |
| An audit or reviewer supplied findings | [Review evidence](references/review-evidence.md) |
| A fix, guard, stateful rule or stated limit must be shown to hold | [Proving a change](references/proving.md) |
| A merge/release needs applicable checks | [Quality gates](references/quality-gates.md); where Deepsec is installed, [its adapter](references/deepsec.md) |
| A branch will become public, merge, deploy or release | [Publish, merge and release](references/release.md) |
| Candidate tests, coverage gaps or measured quality tools would help | [Optional Agentic QE](references/agentic-qe.md) |
| Rust is being written, reviewed or ported | [Steering](references/rust/steering.md), [review](references/rust/review.md), [port](references/rust/port.md) |
| Code will run in a browser | [Browser targets: Rust to WebAssembly](references/rust/browser-wasm.md) |
| The project has already chosen a Rust-native UI framework for desktop and web | [A note on Rust-native UI](references/rust/rune.md) |
| An independent review is needed, or several agents work at once | [Reviewers and other agents](references/participants.md) |
| A concrete project example helps scope the work | [Five worked examples](references/worked-examples.md) |

Load only what the task needs. The [activation template](assets/activation.md)
helps to brief a larger assignment.

## Start from the actual task

1. Read the request, repository instructions, changed files and relevant callers.
   Preserve work owned by other people. Retrieve existing project decisions
   through the host's approved knowledge tools when available. Where the
   repository keeps authored diagram topics, read those covering the area and
   treat a conflict with them as a question to settle before editing.
2. Name the intended behaviour, supported configuration and important failure
   case. Search existing contracts first; ask only when an unresolved choice
   materially changes the work.
3. Choose a check that can distinguish the defect from failed setup, with a
   supported positive control. If execution is blocked, keep investigating but
   do not claim a pass.
4. Declare the smallest adequate scope: files, consumer version, required checks
   and review policy. Security review and paid model calls follow the project's
   cadence and authorisation.

## Implement and establish evidence

- State expectations before substantial implementation and turn the important
  ones into regressions. Prefer the existing owner of the behaviour and shared
  contract fixtures over another copy.
- Show the test failing before the fix and read its first failed assertion; a
  test never seen to fail may not test the defect. Fix the cause, then rerun
  that case, its valid control and the relevant repository gates.
- After a fix, list the sibling paths (other routes, kinds, spellings, writers,
  retries) and test them; fixes often close only the named case.
- Disable a new guard and confirm a named test fails; otherwise it is unproven.
- Make checks fail closed, and test that direction with empty, missing and
  unparseable input; a gate that found nothing to check must not pass.
- Preserve exact commands, raw outputs, revision, uncommitted bytes, features
  and dependency versions, and say whether a figure is local or CI.
- Where risk requires independent review, do not tell the reviewer your
  conclusion, and have later additions reviewed too. A role label or a second
  provider name is not independence.
- After two failed fixes to the same failure, reassess the hypothesis
  and seek another view.
- Report required checks that were unavailable, skipped, timed out or
  inconclusive; leaving them out does not make a gate pass.
- Stop when the applicable checks pass.

## Review findings and delivery

Treat imported findings as hypotheses. Preserve the original export and record
the disposition beside it. Failure to reproduce because setup is unavailable is
not rejection, and a clean review is not proof of correctness.

Use the existing issue/register system. Where a structured adjacent receipt is
useful, Sealmap owns that contract:

```sh
sealmap review init findings.json --out receipts.json
sealmap review check receipts.json --json
sealmap review summary receipts.json
```

These commands require an installed compatible Sealmap. The same tool gives
[code views for sense-checking a change](references/sealmap.md). Add real observations
before claiming resolution. Its CLI checks referenced bytes and structure;
the library's structural validator does not read those files. Neither decides
whether an observation proves the claim. See [review evidence](references/review-evidence.md).

Before completion, inspect the full diff and any required independent review.
Where authored diagram topics exist, list those the diff affects, correct the
ones it made untrue and name any left unreviewed; with Sealmap installed,
[`sealmap pack --diff`](references/sealmap.md) produces that list.
Report changed behaviour, checks actually run, remaining limits, and the next
acceptance condition. Mark each claim confirmed (reproduced, or traced by
reading: say which) or suspected, and list what was not tested. Keep source,
tested, merged, published, adopted and deployed evidence separate. Archive raw
evidence before removing your worktrees or caches. Reducing the scope does not
complete the removed work.

## Background

[Architecture](references/architecture.md) sets out what each part of the method
owns. [Evaluation](references/evaluation.md) covers testing this skill; no
measured improvement is claimed. The Rust material keeps its
[notice](references/rust/NOTICE.md); the [notice of this directory](NOTICE)
says which files are first-party, which are third-party and under which terms.
