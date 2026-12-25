# Inline review: the local fidelity loop

The external review never sees code. The inline review exists to check the
code: does each topic still tell the truth about it? It runs while a topic is
written, re-stamped or touched by a code change, as a back-and-forth with
whoever owns the topic.

## Which topics

- **A topic just written or edited:** that topic.
- **After a code change:** the topics whose `sources:` include a changed file.
  For example:

  `git diff --name-only <topic's verified_commit>..HEAD -- <sources>`

  For each topic, list the files changed since its declared revision.
- **Before an external review of a corpus you have not touched in a while:**
  the topics with the oldest `verified_commit`, oldest first.

## Independent review brief

```
You are reviewing one diagrams-as-code topic for fidelity to the code it cites.
Read-only: do not edit any file.

Topic: <path to the topic .md>
Repository root(s): <path, or one per repo for a multi-repo corpus>
Declared revision: <verified_commit>. Read the code at that revision
(git show <sha>:<path>) unless told the topic is being re-stamped against HEAD.

For every diagram and every prose claim that carries a path:line citation,
read the cited lines and the enclosing function, and judge the claim. Report
only faults, each as:

### F-01 — one-line title
- Topics: <topic id and diagram id>
- Evidence: <the claim as written> vs <what the code at path:line does>
- Failure: <what a reader of the topic would wrongly believe>
- Confidence: high, medium or low
- Class: wrong-callee | missing-call | invented-edge | stale-claim |
  adr-contradiction | unsupported-claim | code-defect

Resolve each citation in its owning repository, then trace the actual entry
point and consumed lockfile/vendor/package version. A newer producer HEAD is a
separate observation. State missing source or runtime as inconclusive; do not
call it a rejected finding. For stateful flows, check writes, secondary indexes,
response/delivery, restart/retry and rejected-object reads where relevant.
Rendering and citation existence prove neither semantics nor runtime activation.

Use class code-defect when the topic is accurate and the code itself is wrong.
End with one line: "checked N citations, M faults".
```

## Fault classes

| Class | Meaning | Fix lands in |
|---|---|---|
| wrong-callee | an edge names a function the code does not call there | topic |
| missing-call | a call the topic's own scope includes is not drawn | topic |
| invented-edge | a participant or edge with no basis in the code | topic |
| stale-claim | true at an earlier revision, false now | topic, and re-stamp it |
| adr-contradiction | the topic or code contradicts a governing ADR | a register marker, or the ADR |
| unsupported-claim | a narrative sentence no citation backs | topic |
| code-defect | the topic is accurate and the code is wrong | code, test first |

## The loop

1. The reviewer reports faults.
2. The author fixes the topic faults.
3. Run `stratum-diagram-index docs/diagrams --check --strict-citations` and `--render` again.
4. Repeat until the reviewer reports none.

`code-defect` and `adr-contradiction` findings leave the loop. Triage them as
SKILL.md describes for findings from a model review: reproduce each one
locally before proposing a change.
