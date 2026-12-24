---
name: diagrams-as-code
description: "Explain how a repository fits together with Mermaid diagrams of the codebase, check path and line citations at a declared Git revision, regenerate the diagram index and audit coverage or drift."
---

# Repository diagrams

1. Agree the source roots and revision. Start with one subsystem under `docs/diagrams/<area>/`. Read the [topic contract](references/topic-contract.md) and adapt the [template](assets/topic-template.md). Reuse existing IDs and preserve links to superseded panels.
2. Trace each decision through the code at the declared revision. Cite the file and line for the claim. Clearly mark observations from a dirty tree. Write the [developer and product narratives](references/authoring-guidance.md) and record unanswered questions in the [register](references/register-markers.md).
3. Run the checks below from the repository root. Limit an edit cycle with `--only <part of the topic file's path>` (for example `--only 01-topic`), then check the full corpus. The filter matches file paths, not topic ids, and a filter that matches nothing checks nothing and still exits 0, so read the count of topic files it reports. Review the [verification rules](references/verification.md). A resolving citation can still point at the wrong behaviour. Inspect each claim against the source.

```sh
stratum-diagram-index docs/diagrams --check --strict-citations
stratum-diagram-index docs/diagrams --check --render --report report.json
```

The second command writes SVGs and a report. Run only on trusted corpus configuration and authorised source trees, including sibling repositories listed in the topic. Check the output paths first. Review readability and split crowded diagrams. Missing history or a skipped source check leaves the corresponding claims unverified.

4. When updating the published index, run `stratum-diagram-index docs/diagrams --strict-citations` and review the generated Markdown diff. Keep unresolved findings visible. Report the revision, verified scope and any skipped checks. For a single standalone diagram use `mermaid-diagrams`.
